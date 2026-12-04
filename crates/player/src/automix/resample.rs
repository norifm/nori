//! Sample-rate (and mono/stereo) conversion wherever two formats disagree: the incoming side of a transition,
//! a device that will not open at a song's rate, a station that changes rate mid-stream.
//!
//! A polyphase Kaiser-windowed sinc: flat to 0.45 of the lower rate, at least 100 dB down past 0.5 of it.
//! Ratios with at most [`EXACT_PHASES`] steps get a row per output position; others interpolate between
//! [`PHASES`] rows. Output positions are counted in exact fractions (no drift). The filter is zero-phase and
//! holds back half its taps of input (under 2 ms). At the same rate only the channels are converted.

use std::sync::Arc;

use crate::dither::Dither;
use crate::pcm::Encoding;

/// Taps at the lower of the two rates (a 110 dB Kaiser design over the 0.05 transition band needs 142).
pub(crate) const TAPS: usize = 144;
/// Phases of an interpolated table, for a ratio with more steps than [`EXACT_PHASES`].
pub(crate) const PHASES: usize = 256;
/// The most steps a ratio may have for a row of its own per step.
pub(crate) const EXACT_PHASES: usize = 512;
/// The passband's edge and the stopband's, as fractions of the lower rate.
pub(crate) const PASS: f64 = 0.45;
pub(crate) const STOP: f64 = 0.5;
/// The stopband's designed depth, dB.
const ATTENUATION_DB: f64 = 110.0;

/// One pair of rates' coefficients: `phases + 1` rows of `taps` (the extra row lets interpolation not wrap).
struct Table {
    taps: usize,
    phases: usize,
    /// Rows of `taps`, row `p` for an output falling `p / phases` of the way from one input sample to the next.
    coef: Vec<f32>,
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// The zeroth-order modified Bessel function of the first kind, for the Kaiser window.
fn bessel_i0(x: f64) -> f64 {
    let (mut sum, mut term, q) = (1.0, 1.0, x * x / 4.0);
    for k in 1..64 {
        term *= q / (k * k) as f64;
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}

impl Table {
    fn design(in_rate: u32, out_rate: u32) -> Table {
        let g = gcd(in_rate as u64, out_rate as u64);
        let steps = (out_rate as u64 / g) as usize;
        let phases = if steps <= EXACT_PHASES { steps } else { PHASES };
        // Cut-off mid-transition band, normalised to the input rate.
        let r = (out_rate as f64 / in_rate as f64).min(1.0);
        let fc = (PASS + STOP) / 2.0 * r;
        let taps = ((TAPS as f64 / r).ceil() as usize).div_ceil(4) * 4;
        let beta = 0.1102 * (ATTENUATION_DB - 8.7);
        let half = taps as f64 / 2.0;
        let i0_beta = bessel_i0(beta);
        let mut coef = vec![0f32; (phases + 1) * taps];
        for p in 0..=phases {
            let frac = p as f64 / phases as f64;
            let row = &mut coef[p * taps..(p + 1) * taps];
            let mut h = vec![0f64; taps];
            for (k, v) in h.iter_mut().enumerate() {
                // Tap k reads input sample (i - taps/2 + 1 + k) for an output at i + frac.
                let t = k as f64 - (half - 1.0) - frac;
                let x = std::f64::consts::PI * 2.0 * fc * t;
                let sinc = if x.abs() < 1e-12 { 1.0 } else { x.sin() / x };
                let w = (t / half).clamp(-1.0, 1.0);
                *v = 2.0 * fc * sinc * bessel_i0(beta * (1.0 - w * w).sqrt()) / i0_beta;
            }
            // Each row passes DC exactly.
            let sum: f64 = h.iter().sum();
            for (d, v) in row.iter_mut().zip(&h) {
                *d = (v / sum) as f32;
            }
        }
        Table { taps, phases, coef }
    }

    fn row(&self, p: usize) -> &[f32] {
        &self.coef[p * self.taps..(p + 1) * self.taps]
    }
}

/// Tables by pair of rates, the last six designed (a design takes about a millisecond). Whoever makes
/// converters keeps one, so a new converter between the same rates reuses the table.
#[derive(Default)]
pub struct Tables(Vec<((u32, u32), Arc<Table>)>);

impl Tables {
    fn get(&mut self, in_rate: u32, out_rate: u32) -> Arc<Table> {
        if let Some(t) = self.0.iter().find(|t| t.0 == (in_rate, out_rate)) {
            return t.1.clone();
        }
        let t = Arc::new(Table::design(in_rate, out_rate));
        if self.0.len() >= 6 {
            self.0.remove(0);
        }
        self.0.push(((in_rate, out_rate), t.clone()));
        t
    }
}

pub struct Resampler {
    in_ch: usize,
    out_ch: usize,
    /// Channels the filter runs on: the fewer of the two.
    ch: usize,
    /// None at the same rate: only the channels change.
    table: Option<Arc<Table>>,
    /// The ratio in lowest terms: `num` input samples per `den` output samples.
    num: u64,
    den: u64,
    /// Precomputed `num / den` and `num % den` so advancing `at`/`frac` needs no division.
    step_at: i64,
    step_frac: u64,
    /// The next output's place: input sample `at` (counted from the stream's start) and `frac / den` on.
    at: i64,
    frac: u64,
    /// Input held, one contiguous lane per channel (`hist[1]` unused when `ch == 1`); sample 0 is `base` (negative: leading silence).
    hist: [Vec<f32>; 2],
    base: i64,
    dither: Dither,
}

impl Resampler {
    pub fn new(tables: &mut Tables, in_rate: i32, in_ch: i32, out_rate: i32, out_ch: i32) -> Option<Resampler> {
        if in_rate <= 0 || out_rate <= 0 || in_rate > 384_000 || out_rate > 384_000 {
            return None;
        }
        if !matches!(in_ch, 1 | 2) || !matches!(out_ch, 1 | 2) {
            return None;
        }
        let g = gcd(in_rate as u64, out_rate as u64);
        let table = (in_rate != out_rate).then(|| tables.get(in_rate as u32, out_rate as u32));
        let ch = in_ch.min(out_ch) as usize;
        let lead = table.as_ref().map_or(0, |t| t.taps / 2 - 1);
        let num = in_rate as u64 / g;
        let den = out_rate as u64 / g;
        Some(Resampler {
            in_ch: in_ch as usize,
            out_ch: out_ch as usize,
            ch,
            table,
            num,
            den,
            step_at: (num / den) as i64,
            step_frac: num % den,
            at: 0,
            frac: 0,
            hist: [vec![0.0; lead], if ch == 2 { vec![0.0; lead] } else { Vec::new() }],
            base: -(lead as i64),
            dither: Dither::new(),
        })
    }

    /// Back to where [`Resampler::new`] starts, keeping the table and the buffer's memory.
    pub fn reset(&mut self) {
        let lead = self.table.as_ref().map_or(0, |t| t.taps / 2 - 1);
        (self.at, self.frac, self.base) = (0, 0, -(lead as i64));
        self.hist[0].clear();
        self.hist[0].resize(lead, 0.0);
        self.hist[1].clear();
        if self.ch == 2 {
            self.hist[1].resize(lead, 0.0);
        }
        self.dither.reset();
    }

    /// Input frames the converter holds back before its output catches up with them.
    pub fn latency_frames(&self) -> usize {
        self.table.as_ref().map_or(0, |t| t.taps / 2)
    }

    /// Converts all of `input` (interleaved, `in_enc`) into the start of `output`. Returns (consumed, produced)
    /// bytes; None when the output is too small (nothing taken).
    pub fn process(&mut self, input: &[u8], in_enc: Encoding, output: &mut [u8], out_enc: Encoding) -> Option<(usize, usize)> {
        let (wi, wo) = (in_enc.width(), out_enc.width());
        let n = input.len() / (wi * self.in_ch);
        if n == 0 {
            return Some((0, 0));
        }
        let cap = output.len() / (wo * self.out_ch);
        let made = self.can_make(self.base + self.hist[0].len() as i64 + n as i64);
        if made > cap {
            return None;
        }
        let samples = n * self.in_ch;
        if wi == 4 {
            keep(&mut self.hist, &input.as_chunks::<4>().0[..samples], self.in_ch, self.ch, f32::from_le_bytes);
        } else {
            keep(&mut self.hist, &input.as_chunks::<2>().0[..samples], self.in_ch, self.ch, |b| i16::from_le_bytes(b) as f32 * (1.0 / 32768.0));
        }
        if self.ch == 2 && self.out_ch == 2 {
            self.render_stereo(made, output, out_enc);
        } else {
            self.render_general(made, output, out_enc);
        }
        // Drop what no output's taps reach again.
        let keep_from = match &self.table {
            Some(t) => self.at - (t.taps / 2 - 1) as i64,
            None => self.at,
        };
        let drop = ((keep_from - self.base).max(0) as usize).min(self.hist[0].len());
        if drop > 0 {
            self.hist[0].drain(..drop);
            if self.ch == 2 {
                self.hist[1].drain(..drop);
            }
            self.base += drop as i64;
        }
        Some((n * wi * self.in_ch, made * wo * self.out_ch))
    }

    /// Stereo-to-stereo fast path: hoists table/phase/encoding dispatch out of the sample loop, uses
    /// contiguous planar FIR dot products and register-kept stereo dithering.
    fn render_stereo(&mut self, made: usize, output: &mut [u8], out_enc: Encoding) {
        let (mut at, mut frac) = (self.at, self.frac);
        let (base, den, step_at, step_frac) = (self.base, self.den, self.step_at, self.step_frac);
        let (hl, hr) = (self.hist[0].as_slice(), self.hist[1].as_slice());
        macro_rules! advance {
            () => {
                at += step_at;
                frac += step_frac;
                if frac >= den {
                    frac -= den;
                    at += 1;
                }
            };
        }
        match (&self.table, out_enc) {
            (None, Encoding::Float) => {
                for dst in output[..made * 8].as_chunks_mut::<8>().0.iter_mut() {
                    let i = (at - base) as usize;
                    dst[..4].copy_from_slice(&hl[i].to_le_bytes());
                    dst[4..].copy_from_slice(&hr[i].to_le_bytes());
                    advance!();
                }
            }
            (None, Encoding::Pcm16) => {
                let mut pairs = [[0f64; 2]; 64];
                let out_pairs = output[..made * 4].as_chunks_mut::<2>().0.as_chunks_mut::<2>().0;
                for out_chunk in out_pairs.chunks_mut(64) {
                    for p in pairs[..out_chunk.len()].iter_mut() {
                        let i = (at - base) as usize;
                        *p = [hl[i].clamp(-1.0, 1.0) as f64, hr[i].clamp(-1.0, 1.0) as f64];
                        advance!();
                    }
                    self.dither.stereo_to_i16(&pairs[..out_chunk.len()], out_chunk, i16::to_le_bytes);
                }
            }
            (Some(t), Encoding::Float) if t.phases as u64 == den => {
                let lead = (t.taps / 2 - 1) as i64;
                let taps = t.taps;
                for dst in output[..made * 8].as_chunks_mut::<8>().0.iter_mut() {
                    let start = (at - lead - base) as usize;
                    let [l, r] = dot2(t.row(frac as usize), &hl[start..start + taps], &hr[start..start + taps]);
                    dst[..4].copy_from_slice(&l.to_le_bytes());
                    dst[4..].copy_from_slice(&r.to_le_bytes());
                    advance!();
                }
            }
            (Some(t), Encoding::Pcm16) if t.phases as u64 == den => {
                let lead = (t.taps / 2 - 1) as i64;
                let taps = t.taps;
                let mut pairs = [[0f64; 2]; 64];
                let out_pairs = output[..made * 4].as_chunks_mut::<2>().0.as_chunks_mut::<2>().0;
                for out_chunk in out_pairs.chunks_mut(64) {
                    for p in pairs[..out_chunk.len()].iter_mut() {
                        let start = (at - lead - base) as usize;
                        let [l, r] = dot2(t.row(frac as usize), &hl[start..start + taps], &hr[start..start + taps]);
                        *p = [l.clamp(-1.0, 1.0) as f64, r.clamp(-1.0, 1.0) as f64];
                        advance!();
                    }
                    self.dither.stereo_to_i16(&pairs[..out_chunk.len()], out_chunk, i16::to_le_bytes);
                }
            }
            (Some(t), Encoding::Float) => {
                let lead = (t.taps / 2 - 1) as i64;
                let taps = t.taps;
                let (phases_f, den_f) = (t.phases as f64, den as f64);
                for dst in output[..made * 8].as_chunks_mut::<8>().0.iter_mut() {
                    let start = (at - lead - base) as usize;
                    let place = frac as f64 * phases_f / den_f;
                    let p = place as usize;
                    let w = (place - p as f64) as f32;
                    let (a, b) = dot2_pair(t.row(p), t.row(p + 1), &hl[start..start + taps], &hr[start..start + taps]);
                    let l = a[0] + w * (b[0] - a[0]);
                    let r = a[1] + w * (b[1] - a[1]);
                    dst[..4].copy_from_slice(&l.to_le_bytes());
                    dst[4..].copy_from_slice(&r.to_le_bytes());
                    advance!();
                }
            }
            (Some(t), Encoding::Pcm16) => {
                let lead = (t.taps / 2 - 1) as i64;
                let taps = t.taps;
                let (phases_f, den_f) = (t.phases as f64, den as f64);
                let mut pairs = [[0f64; 2]; 64];
                let out_pairs = output[..made * 4].as_chunks_mut::<2>().0.as_chunks_mut::<2>().0;
                for out_chunk in out_pairs.chunks_mut(64) {
                    for pair in pairs[..out_chunk.len()].iter_mut() {
                        let start = (at - lead - base) as usize;
                        let place = frac as f64 * phases_f / den_f;
                        let p = place as usize;
                        let w = (place - p as f64) as f32;
                        let (a, b) = dot2_pair(t.row(p), t.row(p + 1), &hl[start..start + taps], &hr[start..start + taps]);
                        let l = a[0] + w * (b[0] - a[0]);
                        let r = a[1] + w * (b[1] - a[1]);
                        *pair = [l.clamp(-1.0, 1.0) as f64, r.clamp(-1.0, 1.0) as f64];
                        advance!();
                    }
                    self.dither.stereo_to_i16(&pairs[..out_chunk.len()], out_chunk, i16::to_le_bytes);
                }
            }
        }
        (self.at, self.frac) = (at, frac);
    }

    /// General channel combinations (mono->mono, mono->stereo, stereo->mono).
    fn render_general(&mut self, made: usize, output: &mut [u8], out_enc: Encoding) {
        let wo = out_enc.width();
        let mut out = [0f32; 2];
        for k in 0..made {
            self.next(&mut out);
            for c in 0..self.out_ch {
                let v = out[c.min(self.ch - 1)];
                let at = (k * self.out_ch + c) * wo;
                if wo == 4 {
                    output[at..at + 4].copy_from_slice(&v.to_le_bytes());
                } else {
                    // Mono spread to stereo keeps one dither noise for both sides.
                    let v = v.clamp(-1.0, 1.0) as f64;
                    let q = if self.ch < self.out_ch { self.dither.to_i16_linked(c, v) } else { self.dither.to_i16(c, v) };
                    output[at..at + 2].copy_from_slice(&q.to_le_bytes());
                }
            }
        }
    }

    /// How many outputs the input up to (not including) sample `end` makes from where the converter is.
    fn can_make(&self, end: i64) -> usize {
        let ahead = self.table.as_ref().map_or(0, |t| t.taps / 2) as i64;
        let avail = end - 1 - ahead - self.at;
        if avail < 0 {
            return 0;
        }
        // Outputs k = 0.. while at + (frac + k·num) / den <= at + avail.
        let limit = (avail as u128 + 1) * self.den as u128;
        let from = self.frac as u128;
        if limit <= from {
            return 0;
        }
        (limit - from).div_ceil(self.num as u128) as usize
    }

    /// The output at the current place, in the filter's channels; the place moves on one output.
    #[inline]
    fn next(&mut self, out: &mut [f32; 2]) {
        match &self.table {
            None => {
                let i = (self.at - self.base) as usize;
                out[0] = self.hist[0][i];
                if self.ch == 2 {
                    out[1] = self.hist[1][i];
                }
            }
            Some(t) => {
                let start = (self.at - (t.taps / 2 - 1) as i64 - self.base) as usize;
                let xl = &self.hist[0][start..start + t.taps];
                if t.phases as u64 == self.den {
                    out[0] = dot1(t.row(self.frac as usize), xl);
                } else {
                    let place = self.frac as f64 * t.phases as f64 / self.den as f64;
                    let p = place as usize;
                    let w = (place - p as f64) as f32;
                    let (a, b) = dot1_pair(t.row(p), t.row(p + 1), xl);
                    out[0] = a + w * (b - a);
                }
            }
        }
        self.at += self.step_at;
        self.frac += self.step_frac;
        if self.frac >= self.den {
            self.frac -= self.den;
            self.at += 1;
        }
    }
}

/// Appends `input` (`in_ch` channels, each sample's float by `load`) to planar `hist` (`ch` lanes): a stereo
/// pair averaged for mono, else each lane filled in order.
fn keep<const W: usize>(hist: &mut [Vec<f32>; 2], input: &[[u8; W]], in_ch: usize, ch: usize, load: impl Fn([u8; W]) -> f32) {
    if in_ch == 2 && ch == 2 {
        let frames = input.len() / 2;
        hist[0].reserve(frames);
        hist[1].reserve(frames);
        for f in input.as_chunks::<2>().0 {
            hist[0].push(load(f[0]));
            hist[1].push(load(f[1]));
        }
    } else if in_ch == 2 && ch == 1 {
        hist[0].reserve(input.len() / 2);
        hist[0].extend(input.as_chunks::<2>().0.iter().map(|f| (load(f[0]) + load(f[1])) * 0.5));
    } else {
        hist[0].reserve(input.len());
        hist[0].extend(input.iter().map(|&b| load(b)));
    }
}

/// One row of coefficients over a single contiguous lane, eight taps at a time.
#[inline(always)]
fn dot1(h: &[f32], x: &[f32]) -> f32 {
    let n = h.len().min(x.len()) / 4;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is baseline on x86_64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::x86_64::*;
        let (mut m0, mut m1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (hp, xp) = (h.as_ptr(), x.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            m0 = _mm_add_ps(m0, _mm_mul_ps(_mm_loadu_ps(hp.add(o0)), _mm_loadu_ps(xp.add(o0))));
            m1 = _mm_add_ps(m1, _mm_mul_ps(_mm_loadu_ps(hp.add(o1)), _mm_loadu_ps(xp.add(o1))));
            i += 2;
        }
        if i < n {
            let off = i * 4;
            m0 = _mm_add_ps(m0, _mm_mul_ps(_mm_loadu_ps(hp.add(off)), _mm_loadu_ps(xp.add(off))));
        }
        let mut out = [0f32; 4];
        _mm_storeu_ps(out.as_mut_ptr(), _mm_add_ps(m0, m1));
        return (out[0] + out[1]) + (out[2] + out[3]);
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON is baseline on aarch64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::aarch64::*;
        let (mut m0, mut m1) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (hp, xp) = (h.as_ptr(), x.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            m0 = vfmaq_f32(m0, vld1q_f32(hp.add(o0)), vld1q_f32(xp.add(o0)));
            m1 = vfmaq_f32(m1, vld1q_f32(hp.add(o1)), vld1q_f32(xp.add(o1)));
            i += 2;
        }
        if i < n {
            let off = i * 4;
            m0 = vfmaq_f32(m0, vld1q_f32(hp.add(off)), vld1q_f32(xp.add(off)));
        }
        let mut out = [0f32; 4];
        vst1q_f32(out.as_mut_ptr(), vaddq_f32(m0, m1));
        return (out[0] + out[1]) + (out[2] + out[3]);
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let mut m = [0f32; 4];
        for (hc, xc) in h.as_chunks::<4>().0[..n].iter().zip(&x.as_chunks::<4>().0[..n]) {
            for j in 0..4 {
                m[j] += hc[j] * xc[j];
            }
        }
        (m[0] + m[1]) + (m[2] + m[3])
    }
}

/// Two adjacent coefficient rows over a single contiguous lane in one pass.
#[inline(always)]
fn dot1_pair(h0: &[f32], h1: &[f32], x: &[f32]) -> (f32, f32) {
    let n = h0.len().min(h1.len()).min(x.len()) / 4;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is baseline on x86_64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::x86_64::*;
        let (mut a0, mut a1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (mut b0, mut b1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (p0, p1, xp) = (h0.as_ptr(), h1.as_ptr(), x.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            let x0 = _mm_loadu_ps(xp.add(o0));
            let x1 = _mm_loadu_ps(xp.add(o1));
            a0 = _mm_add_ps(a0, _mm_mul_ps(_mm_loadu_ps(p0.add(o0)), x0));
            b0 = _mm_add_ps(b0, _mm_mul_ps(_mm_loadu_ps(p1.add(o0)), x0));
            a1 = _mm_add_ps(a1, _mm_mul_ps(_mm_loadu_ps(p0.add(o1)), x1));
            b1 = _mm_add_ps(b1, _mm_mul_ps(_mm_loadu_ps(p1.add(o1)), x1));
            i += 2;
        }
        if i < n {
            let off = i * 4;
            let xv = _mm_loadu_ps(xp.add(off));
            a0 = _mm_add_ps(a0, _mm_mul_ps(_mm_loadu_ps(p0.add(off)), xv));
            b0 = _mm_add_ps(b0, _mm_mul_ps(_mm_loadu_ps(p1.add(off)), xv));
        }
        let (mut oa, mut ob) = ([0f32; 4], [0f32; 4]);
        _mm_storeu_ps(oa.as_mut_ptr(), _mm_add_ps(a0, a1));
        _mm_storeu_ps(ob.as_mut_ptr(), _mm_add_ps(b0, b1));
        return ((oa[0] + oa[1]) + (oa[2] + oa[3]), (ob[0] + ob[1]) + (ob[2] + ob[3]));
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON is baseline on aarch64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::aarch64::*;
        let (mut a0, mut a1) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (mut b0, mut b1) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (p0, p1, xp) = (h0.as_ptr(), h1.as_ptr(), x.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            let x0 = vld1q_f32(xp.add(o0));
            let x1 = vld1q_f32(xp.add(o1));
            a0 = vfmaq_f32(a0, vld1q_f32(p0.add(o0)), x0);
            b0 = vfmaq_f32(b0, vld1q_f32(p1.add(o0)), x0);
            a1 = vfmaq_f32(a1, vld1q_f32(p0.add(o1)), x1);
            b1 = vfmaq_f32(b1, vld1q_f32(p1.add(o1)), x1);
            i += 2;
        }
        if i < n {
            let off = i * 4;
            let xv = vld1q_f32(xp.add(off));
            a0 = vfmaq_f32(a0, vld1q_f32(p0.add(off)), xv);
            b0 = vfmaq_f32(b0, vld1q_f32(p1.add(off)), xv);
        }
        let (mut oa, mut ob) = ([0f32; 4], [0f32; 4]);
        vst1q_f32(oa.as_mut_ptr(), vaddq_f32(a0, a1));
        vst1q_f32(ob.as_mut_ptr(), vaddq_f32(b0, b1));
        return ((oa[0] + oa[1]) + (oa[2] + oa[3]), (ob[0] + ob[1]) + (ob[2] + ob[3]));
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let h0 = &h0.as_chunks::<4>().0[..n];
        let h1 = &h1.as_chunks::<4>().0[..n];
        let x = &x.as_chunks::<4>().0[..n];
        let (mut a, mut b) = ([0f32; 4], [0f32; 4]);
        for i in 0..n {
            let (c0, c1, xc) = (h0[i], h1[i], x[i]);
            for j in 0..4 {
                a[j] += c0[j] * xc[j];
                b[j] += c1[j] * xc[j];
            }
        }
        ((a[0] + a[1]) + (a[2] + a[3]), (b[0] + b[1]) + (b[2] + b[3]))
    }
}

/// One row of coefficients over two contiguous planar stereo lanes, eight taps at a time.
#[inline(always)]
fn dot2(h: &[f32], xl: &[f32], xr: &[f32]) -> [f32; 2] {
    let n = h.len().min(xl.len()).min(xr.len()) / 4;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is baseline on x86_64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::x86_64::*;
        let (mut l0, mut l1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (mut r0, mut r1) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (hp, lp, rp) = (h.as_ptr(), xl.as_ptr(), xr.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            let h0 = _mm_loadu_ps(hp.add(o0));
            let h1 = _mm_loadu_ps(hp.add(o1));
            l0 = _mm_add_ps(l0, _mm_mul_ps(h0, _mm_loadu_ps(lp.add(o0))));
            r0 = _mm_add_ps(r0, _mm_mul_ps(h0, _mm_loadu_ps(rp.add(o0))));
            l1 = _mm_add_ps(l1, _mm_mul_ps(h1, _mm_loadu_ps(lp.add(o1))));
            r1 = _mm_add_ps(r1, _mm_mul_ps(h1, _mm_loadu_ps(rp.add(o1))));
            i += 2;
        }
        if i < n {
            let off = i * 4;
            let hv = _mm_loadu_ps(hp.add(off));
            l0 = _mm_add_ps(l0, _mm_mul_ps(hv, _mm_loadu_ps(lp.add(off))));
            r0 = _mm_add_ps(r0, _mm_mul_ps(hv, _mm_loadu_ps(rp.add(off))));
        }
        let (mut ol, mut or) = ([0f32; 4], [0f32; 4]);
        _mm_storeu_ps(ol.as_mut_ptr(), _mm_add_ps(l0, l1));
        _mm_storeu_ps(or.as_mut_ptr(), _mm_add_ps(r0, r1));
        return [(ol[0] + ol[1]) + (ol[2] + ol[3]), (or[0] + or[1]) + (or[2] + or[3])];
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON is baseline on aarch64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::aarch64::*;
        let (mut l0, mut l1) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (mut r0, mut r1) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (hp, lp, rp) = (h.as_ptr(), xl.as_ptr(), xr.as_ptr());
        let mut i = 0;
        while i + 1 < n {
            let o0 = i * 4;
            let o1 = o0 + 4;
            let h0 = vld1q_f32(hp.add(o0));
            let h1 = vld1q_f32(hp.add(o1));
            l0 = vfmaq_f32(l0, h0, vld1q_f32(lp.add(o0)));
            r0 = vfmaq_f32(r0, h0, vld1q_f32(rp.add(o0)));
            l1 = vfmaq_f32(l1, h1, vld1q_f32(lp.add(o1)));
            r1 = vfmaq_f32(r1, h1, vld1q_f32(rp.add(o1)));
            i += 2;
        }
        if i < n {
            let off = i * 4;
            let hv = vld1q_f32(hp.add(off));
            l0 = vfmaq_f32(l0, hv, vld1q_f32(lp.add(off)));
            r0 = vfmaq_f32(r0, hv, vld1q_f32(rp.add(off)));
        }
        let (mut ol, mut or) = ([0f32; 4], [0f32; 4]);
        vst1q_f32(ol.as_mut_ptr(), vaddq_f32(l0, l1));
        vst1q_f32(or.as_mut_ptr(), vaddq_f32(r0, r1));
        return [(ol[0] + ol[1]) + (ol[2] + ol[3]), (or[0] + or[1]) + (or[2] + or[3])];
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let h = &h.as_chunks::<4>().0[..n];
        let xl = &xl.as_chunks::<4>().0[..n];
        let xr = &xr.as_chunks::<4>().0[..n];
        let (mut l, mut r) = ([0f32; 4], [0f32; 4]);
        for i in 0..n {
            let (hc, lc, rc) = (h[i], xl[i], xr[i]);
            for j in 0..4 {
                l[j] += hc[j] * lc[j];
                r[j] += hc[j] * rc[j];
            }
        }
        [(l[0] + l[1]) + (l[2] + l[3]), (r[0] + r[1]) + (r[2] + r[3])]
    }
}

/// Two adjacent coefficient rows over two contiguous planar stereo lanes in one pass.
#[inline(always)]
fn dot2_pair(h0: &[f32], h1: &[f32], xl: &[f32], xr: &[f32]) -> ([f32; 2], [f32; 2]) {
    let n = h0.len().min(h1.len()).min(xl.len()).min(xr.len()) / 4;
    #[cfg(target_arch = "x86_64")]
    // SAFETY: SSE2 is baseline on x86_64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::x86_64::*;
        let (mut al, mut ar) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (mut bl, mut br) = (_mm_setzero_ps(), _mm_setzero_ps());
        let (p0, p1, lp, rp) = (h0.as_ptr(), h1.as_ptr(), xl.as_ptr(), xr.as_ptr());
        for i in 0..n {
            let off = i * 4;
            let c0 = _mm_loadu_ps(p0.add(off));
            let c1 = _mm_loadu_ps(p1.add(off));
            let lv = _mm_loadu_ps(lp.add(off));
            let rv = _mm_loadu_ps(rp.add(off));
            al = _mm_add_ps(al, _mm_mul_ps(c0, lv));
            ar = _mm_add_ps(ar, _mm_mul_ps(c0, rv));
            bl = _mm_add_ps(bl, _mm_mul_ps(c1, lv));
            br = _mm_add_ps(br, _mm_mul_ps(c1, rv));
        }
        let (mut oal, mut oar, mut obl, mut obr) = ([0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4]);
        _mm_storeu_ps(oal.as_mut_ptr(), al);
        _mm_storeu_ps(oar.as_mut_ptr(), ar);
        _mm_storeu_ps(obl.as_mut_ptr(), bl);
        _mm_storeu_ps(obr.as_mut_ptr(), br);
        return (
            [(oal[0] + oal[1]) + (oal[2] + oal[3]), (oar[0] + oar[1]) + (oar[2] + oar[3])],
            [(obl[0] + obl[1]) + (obl[2] + obl[3]), (obr[0] + obr[1]) + (obr[2] + obr[3])],
        );
    }
    #[cfg(target_arch = "aarch64")]
    // SAFETY: NEON is baseline on aarch64; slices have at least `n * 4` elements.
    unsafe {
        use core::arch::aarch64::*;
        let (mut al, mut ar) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (mut bl, mut br) = (vdupq_n_f32(0.0), vdupq_n_f32(0.0));
        let (p0, p1, lp, rp) = (h0.as_ptr(), h1.as_ptr(), xl.as_ptr(), xr.as_ptr());
        for i in 0..n {
            let off = i * 4;
            let c0 = vld1q_f32(p0.add(off));
            let c1 = vld1q_f32(p1.add(off));
            let lv = vld1q_f32(lp.add(off));
            let rv = vld1q_f32(rp.add(off));
            al = vaddq_f32(al, vmulq_f32(c0, lv));
            ar = vaddq_f32(ar, vmulq_f32(c0, rv));
            bl = vaddq_f32(bl, vmulq_f32(c1, lv));
            br = vaddq_f32(br, vmulq_f32(c1, rv));
        }
        let (mut oal, mut oar, mut obl, mut obr) = ([0f32; 4], [0f32; 4], [0f32; 4], [0f32; 4]);
        vst1q_f32(oal.as_mut_ptr(), al);
        vst1q_f32(oar.as_mut_ptr(), ar);
        vst1q_f32(obl.as_mut_ptr(), bl);
        vst1q_f32(obr.as_mut_ptr(), br);
        return (
            [(oal[0] + oal[1]) + (oal[2] + oal[3]), (oar[0] + oar[1]) + (oar[2] + oar[3])],
            [(obl[0] + obl[1]) + (obl[2] + obl[3]), (obr[0] + obr[1]) + (obr[2] + obr[3])],
        );
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let h0 = &h0.as_chunks::<4>().0[..n];
        let h1 = &h1.as_chunks::<4>().0[..n];
        let xl = &xl.as_chunks::<4>().0[..n];
        let xr = &xr.as_chunks::<4>().0[..n];
        let (mut al, mut ar) = ([0f32; 4], [0f32; 4]);
        let (mut bl, mut br) = ([0f32; 4], [0f32; 4]);
        for i in 0..n {
            let (c0, c1, lc, rc) = (h0[i], h1[i], xl[i], xr[i]);
            for j in 0..4 {
                al[j] += c0[j] * lc[j];
                ar[j] += c0[j] * rc[j];
                bl[j] += c1[j] * lc[j];
                br[j] += c1[j] * rc[j];
            }
        }
        (
            [(al[0] + al[1]) + (al[2] + al[3]), (ar[0] + ar[1]) + (ar[2] + ar[3])],
            [(bl[0] + bl[1]) + (bl[2] + bl[3]), (br[0] + br[1]) + (br[2] + br[3])],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, hz: f64, frames: usize) -> Vec<i16> {
        (0..frames).map(|i| ((i as f64 * hz * std::f64::consts::TAU / rate as f64).sin() * 20000.0) as i16).collect()
    }

    fn bytes_of(s: &[i16]) -> Vec<u8> {
        s.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    fn shorts_of(b: &[u8]) -> Vec<i16> {
        b.as_chunks::<2>().0.iter().map(|&c| i16::from_le_bytes(c)).collect()
    }

    fn floats(b: &[u8]) -> Vec<f64> {
        b.as_chunks::<4>().0.iter().map(|&c| f32::from_le_bytes(c) as f64).collect()
    }

    /// `x` (mono float) through a converter from `a` to `b` Hz, in float, in buffers of `chunk` frames.
    fn convert(x: &[f64], a: u32, b: u32, chunk: usize) -> Vec<f64> {
        let mut r = Resampler::new(&mut Tables::default(), a as i32, 1, b as i32, 1).unwrap();
        let mut out = Vec::new();
        let mut buf = vec![0u8; (chunk * b as usize / a as usize + 8) * 4];
        for c in x.chunks(chunk) {
            let bytes: Vec<u8> = c.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect();
            let (_, made) = r.process(&bytes, Encoding::Float, &mut buf, Encoding::Float).unwrap();
            out.extend(floats(&buf[..made]));
        }
        out
    }

    /// Amplitude of `x` at `hz` (and the residue once that sine is fitted out, as a fraction of it), over the
    /// middle of it, where the filter has settled.
    fn fit(x: &[f64], rate: u32, hz: f64) -> (f64, f64) {
        let x = &x[x.len() / 4..x.len() * 3 / 4];
        let w = std::f64::consts::TAU * hz / rate as f64;
        // Least squares on sin and cos over the window (at an offset, so the start of `x` is t = 0).
        let (mut ss, mut sc, mut cc, mut xs, mut xc) = (0.0, 0.0, 0.0, 0.0, 0.0);
        for (i, v) in x.iter().enumerate() {
            let (s, c) = ((w * i as f64).sin(), (w * i as f64).cos());
            ss += s * s;
            sc += s * c;
            cc += c * c;
            xs += v * s;
            xc += v * c;
        }
        let det = ss * cc - sc * sc;
        let (a, b) = ((xs * cc - xc * sc) / det, (xc * ss - xs * sc) / det);
        let amp = (a * a + b * b).sqrt();
        let resid = x.iter().enumerate().map(|(i, v)| (v - a * (w * i as f64).sin() - b * (w * i as f64).cos()).powi(2)).sum::<f64>() / x.len() as f64;
        (amp, resid.sqrt() / (amp / 2f64.sqrt()).max(1e-30))
    }

    fn tone(rate: u32, hz: f64, secs: f64, amp: f64) -> Vec<f64> {
        (0..(rate as f64 * secs) as usize).map(|i| amp * (std::f64::consts::TAU * hz * i as f64 / rate as f64).sin()).collect()
    }

    fn db(x: f64) -> f64 {
        20.0 * x.log10()
    }

    #[test]
    fn same_rate_is_a_passthrough() {
        let mut r = Resampler::new(&mut Tables::default(), 44100, 2, 44100, 2).unwrap();
        let l = sine(44100, 440.0, 1000);
        let stereo: Vec<i16> = l.iter().flat_map(|v| [*v, (*v / 2)]).collect();
        let input = bytes_of(&stereo);
        let mut out = vec![0u8; 20000];
        let (used, made) = r.process(&input, Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
        assert_eq!(used, input.len());
        assert_eq!(shorts_of(&out[..made]), stereo, "sample for sample, nothing held back");
    }

    #[test]
    fn rate_change_keeps_tone() {
        let mut r = Resampler::new(&mut Tables::default(), 44100, 1, 48000, 1).unwrap();
        let input = bytes_of(&sine(44100, 1000.0, 4410));
        let mut out = vec![0u8; 20000];
        let (used, made) = r.process(&input, Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
        assert_eq!(used, input.len());
        // Everything but the filter's look-ahead.
        let frames = made / 2;
        let held = r.latency_frames() * 48000 / 44100;
        assert!((frames as i64 - (4800 - held) as i64).abs() <= 2, "{frames}");
        let back: Vec<f64> = shorts_of(&out[..made]).iter().map(|v| *v as f64).collect();
        let (amp, resid) = fit(&back, 48000, 1000.0);
        assert!((amp - 20000.0).abs() < 20.0 && resid < 1e-3, "{amp} {resid}");
    }

    #[test]
    fn split_buffers_match_one_whole_one() {
        let x: Vec<f64> = tone(48000, 500.0, 0.5, 0.5).iter().zip(tone(48000, 7777.0, 0.5, 0.3)).map(|(a, b)| a + b).collect();
        let whole = convert(&x, 48000, 44100, x.len());
        for chunk in [1, 7, 100, 1024] {
            let split = convert(&x, 48000, 44100, chunk);
            assert_eq!(split.len(), whole.len(), "{chunk}");
            assert!(split.iter().zip(&whole).all(|(a, b)| a == b), "in buffers of {chunk} frames: the same samples");
        }
    }

    #[test]
    fn reset_is_a_new_converter() {
        for (a, b) in [(48000, 44100), (44100, 44100)] {
            let stereo = |hz| bytes_of(&sine(a, hz, 3000).iter().flat_map(|v| [*v, *v / 3]).collect::<Vec<_>>());
            let (first, then) = (stereo(440.0), stereo(1234.0));
            let mut out = vec![0u8; 40000];
            let mut used = Resampler::new(&mut Tables::default(), a as i32, 2, b, 2).unwrap();
            used.process(&first, Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
            used.reset();
            let (_, made) = used.process(&then, Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
            let mut fresh_out = vec![0u8; 40000];
            let (_, fresh) = Resampler::new(&mut Tables::default(), a as i32, 2, b, 2).unwrap().process(&then, Encoding::Pcm16, &mut fresh_out, Encoding::Pcm16).unwrap();
            assert_eq!(out[..made], fresh_out[..fresh], "{a} -> {b}");
        }
    }

    #[test]
    fn mono_to_stereo_and_back() {
        let mut r = Resampler::new(&mut Tables::default(), 44100, 1, 44100, 2).unwrap();
        let input = bytes_of(&sine(44100, 440.0, 500));
        let mut out = vec![0u8; 20000];
        let (_, made) = r.process(&input, Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
        assert_eq!(made, 500 * 2 * 2);
        let back = shorts_of(&out[..made]);
        assert!(back.as_chunks::<2>().0.iter().all(|c| c[0] == c[1]));
        let mut r = Resampler::new(&mut Tables::default(), 44100, 2, 44100, 1).unwrap();
        let mut mono = vec![0u8; 20000];
        let (_, made) = r.process(&out[..made], Encoding::Pcm16, &mut mono, Encoding::Pcm16).unwrap();
        assert_eq!(made, 500 * 2);
        assert_eq!(shorts_of(&mono[..made]), shorts_of(&input));
        // And across rates: stereo 48 kHz to mono 44.1 kHz is the two sides' average, converted.
        let mut r = Resampler::new(&mut Tables::default(), 48000, 2, 44100, 1).unwrap();
        let x = sine(48000, 1000.0, 9600);
        let st: Vec<i16> = x.iter().flat_map(|v| [*v, *v / 3]).collect();
        let mut out = vec![0u8; 40000];
        let (_, made) = r.process(&bytes_of(&st), Encoding::Pcm16, &mut out, Encoding::Pcm16).unwrap();
        let (amp, _) = fit(&shorts_of(&out[..made]).iter().map(|v| *v as f64).collect::<Vec<_>>(), 44100, 1000.0);
        assert!((amp - 20000.0 * 2.0 / 3.0).abs() < 20.0, "{amp}");
    }

    #[test]
    fn filter_quality() {
        for (a, b) in [(44100u32, 48000u32), (48000, 44100), (96000, 44100), (44100, 96000), (192000, 48000), (44100, 47999)] {
            let low = a.min(b) as f64;
            let mut worst = 0.0f64;
            for k in 1..=18 {
                let hz = low * PASS * k as f64 / 18.0;
                let y = convert(&tone(a, hz, 0.25, 0.5), a, b, 4096);
                let (amp, resid) = fit(&y, b, hz);
                worst = worst.max(db(amp / 0.5).abs());
                assert!(resid < 1e-4, "{a} -> {b}, {hz:.0} Hz: {resid:e} of the tone is something else");
            }
            eprintln!("{a} -> {b}: passband within {worst:.4} dB");
            assert!(worst < 0.1, "{a} -> {b}: {worst:.3} dB");
        }

        // Past 0.5 of the lower rate: no aliasing on a downsample, no images on an upsample.
        for (a, b) in [(48000u32, 44100u32), (96000, 44100), (96000, 48000), (192000, 44100), (48000, 44099)] {
            let mut worst = f64::MIN;
            let top = a as f64 / 2.0;
            for k in 0..24 {
                let hz = b.min(a) as f64 * STOP + (top - b.min(a) as f64 * STOP) * (k as f64 + 0.5) / 24.0;
                let y = convert(&tone(a, hz, 0.25, 0.5), a, b, 4096);
                let mid = &y[y.len() / 4..y.len() * 3 / 4];
                let rms = (mid.iter().map(|v| v * v).sum::<f64>() / mid.len() as f64).sqrt();
                worst = worst.max(db(rms * 2f64.sqrt() / 0.5));
            }
            eprintln!("{a} -> {b}: the stopband at {worst:.1} dB");
            assert!(worst < -100.0, "{a} -> {b}: {worst:.1} dB gets through");
        }
        for b in [48000u32, 96000, 47999] {
            let hz = 44100.0 * 0.44;
            let y = convert(&tone(44100, hz, 0.25, 0.5), 44100, b, 4096);
            let (amp, resid) = fit(&y, b, hz);
            eprintln!("44100 -> {b}: all but the tone {:.1} dB", db(resid * amp / 0.5));
            assert!(db(resid * amp / 0.5) < -100.0, "44100 -> {b}: an image at {:.1} dB", db(resid * amp / 0.5));
        }

        // Sweep matches to 90 db.
        for (a, b) in [(48000u32, 44100u32), (44100, 48000), (88200, 44100)] {
            let low = a.min(b) as f64;
            let (f0, f1, secs) = (20.0, low * 0.42, 2.0);
            let k = (f1 / f0).ln() / secs;
            let at = |t: f64| 0.5 * (std::f64::consts::TAU * f0 * ((k * t).exp() - 1.0) / k).sin();
            let x: Vec<f64> = (0..(a as f64 * secs) as usize).map(|i| at(i as f64 / a as f64)).collect();
            let y = convert(&x, a, b, 1000);
            let want: Vec<f64> = (0..y.len()).map(|i| at(i as f64 / b as f64)).collect();
            // Past the onset, which is a step.
            let from = b as usize / 10;
            let err = (y[from..].iter().zip(&want[from..]).map(|(p, q)| (p - q).powi(2)).sum::<f64>() / (y.len() - from) as f64).sqrt();
            eprintln!("{a} -> {b}: a sweep to {f1:.0} Hz off by {:.1} dB", db(err / 0.5 * 2f64.sqrt()));
            assert!(db(err / 0.5 * 2f64.sqrt()) < -90.0, "{a} -> {b}: {:.1} dB", db(err / 0.5 * 2f64.sqrt()));
        }
    }

    #[test]
    fn pcm16_output_is_dithered() {
        let x = tone(48000, 1000.0, 0.2, 0.5);
        let bytes: Vec<u8> = x.iter().flat_map(|v| (*v as f32).to_le_bytes()).collect();
        let mut r = Resampler::new(&mut Tables::default(), 48000, 1, 44100, 1).unwrap();
        let mut out = vec![0u8; 40000];
        let (_, made) = r.process(&bytes, Encoding::Float, &mut out, Encoding::Pcm16).unwrap();
        let y: Vec<f64> = shorts_of(&out[..made]).iter().map(|v| *v as f64 / 32768.0).collect();
        let (amp, resid) = fit(&y, 44100, 1000.0);
        // TPDF plus rounding: a quarter of a step squared of noise, against the tone.
        let floor = (0.25f64).sqrt() / 32768.0;
        assert!((amp - 0.5).abs() < 1e-4 && (resid * amp / 2f64.sqrt() / floor - 1.0).abs() < 0.2, "{amp} {resid}");
    }

    #[test]
    fn nonsense_is_refused() {
        assert!(Resampler::new(&mut Tables::default(), 0, 2, 44100, 2).is_none());
        assert!(Resampler::new(&mut Tables::default(), 44100, 6, 44100, 2).is_none());
        assert!(Resampler::new(&mut Tables::default(), 44100, 2, 44100, 6).is_none());
        let mut r = Resampler::new(&mut Tables::default(), 44100, 2, 48000, 2).unwrap();
        assert!(r.process(&[0u8; 4000], Encoding::Pcm16, &mut [0u8; 4], Encoding::Pcm16).is_none());
    }

    #[test]
    #[ignore]
    fn bench_resampler_tmp() {
        let mut tables = Tables::default();
        for (name, a, b, in_enc, out_enc) in [
            ("44.1->48 s16->s16", 44100i32, 48000i32, Encoding::Pcm16, Encoding::Pcm16),
            ("48->44.1 s16->s16", 48000, 44100, Encoding::Pcm16, Encoding::Pcm16),
            ("44.1->48 f32->f32", 44100, 48000, Encoding::Float, Encoding::Float),
            ("96->44.1 f32->s16", 96000, 44100, Encoding::Float, Encoding::Pcm16),
            ("44.1->47999 f32->f32", 44100, 47999, Encoding::Float, Encoding::Float),
        ] {
            let mut r = Resampler::new(&mut tables, a, 2, b, 2).unwrap();
            // 10 seconds of stereo music in 1024-frame chunks.
            let frames = a as usize * 10;
            let input: Vec<u8> = match in_enc {
                Encoding::Pcm16 => (0..frames * 2).flat_map(|i| ((i as f32 * 0.01).sin() * 20000.0).round().clamp(-32768.0, 32767.0).to_bits().to_le_bytes()[..2].to_vec()).collect(),
                Encoding::Float => (0..frames * 2).flat_map(|i| ((i as f32 * 0.01).sin() * 0.6).to_le_bytes()).collect(),
            };
            let chunk_bytes = 1024 * 2 * in_enc.width();
            let mut out = vec![0u8; (1024 * b as usize / a as usize + 16) * 2 * out_enc.width()];
            let mut digest = 0xcbf2_9ce4_8422_2325u64;
            let t = std::time::Instant::now();
            for c in input.chunks(chunk_bytes) {
                let (_, made) = r.process(c, in_enc, &mut out, out_enc).unwrap();
                for &byte in &out[..made] {
                    digest = (digest ^ byte as u64).wrapping_mul(0x100_0000_01b3);
                }
            }
            let ms_per_min = t.elapsed().as_secs_f64() * 1000.0 * 6.0;
            println!("resample: {name:<22} {ms_per_min:6.2} ms/min | digest {digest:016x}");
        }
    }
}
