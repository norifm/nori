//! Sample-rate (and mono/stereo) conversion wherever two formats disagree: the incoming side of a transition,
//! a device that will not open at a song's rate, a station that changes rate mid-stream.
//!
//! A polyphase Kaiser-windowed sinc: flat to 0.45 of the lower rate, at least 100 dB down past 0.5 of it,
//! or past 0.55 where that rate is 44.1 kHz or more: what then folds over lands above 19.8 kHz, which nobody
//! hears, for half the work.
//! Ratios with at most [`EXACT_PHASES`] steps get a row per output position; others interpolate between
//! [`PHASES`] rows. Output positions are counted in exact fractions (no drift). The filter is zero-phase and
//! holds back half its taps of input (under 2 ms). At the same rate only channels and encoding can change.

use std::sync::Arc;
use wide::f32x4;

use crate::dither::Dither;
use crate::pcm::Encoding;

/// Taps at the lower of the two rates (a 110 dB Kaiser design over the 0.05 transition band needs 142), and
/// over the wider band of [`WIDE_HZ`] and up.
pub(crate) const TAPS: usize = 144;
const WIDE_TAPS: usize = 72;
/// Phases of an interpolated table, for a ratio with more steps than [`EXACT_PHASES`].
pub(crate) const PHASES: usize = 256;
/// The most steps a ratio may have for a row of its own per step.
pub(crate) const EXACT_PHASES: usize = 512;
/// The passband's edge and the stopband's, as fractions of the lower rate.
pub(crate) const PASS: f64 = 0.45;
pub(crate) const STOP: f64 = 0.5;
/// The lower rate from which the stopband starts at [`WIDE_STOP`]: the passband then ends at 19.8 kHz, and what
/// the wider transition lets fold over it stays above that.
const WIDE_HZ: u32 = 44_100;
const WIDE_STOP: f64 = 0.55;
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
        let (most, stop) = if in_rate.min(out_rate) >= WIDE_HZ { (WIDE_TAPS, WIDE_STOP) } else { (TAPS, STOP) };
        let fc = (PASS + stop) / 2.0 * r;
        let taps = ((most as f64 / r).ceil() as usize).div_ceil(4) * 4;
        let beta = 0.1102 * (ATTENUATION_DB - 8.7);
        let half = taps as f64 / 2.0;
        let i0_beta = bessel_i0(beta);
        let mut coef = vec![0f32; (phases + 1) * taps];
        let mut h = vec![0f64; taps];
        for p in 0..=phases {
            let frac = p as f64 / phases as f64;
            let row = &mut coef[p * taps..(p + 1) * taps];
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

/// Bound the history allocation independently of the size of the caller's buffers.
const INPUT_BLOCK: usize = 1024;
/// Render into a small stack buffer to dither stereo samples in batches.
const OUTPUT_BLOCK: usize = 64;

pub struct Resampler {
    in_ch: usize,
    out_ch: usize,
    /// Channels the filter runs on: the fewer of the two.
    ch: usize,
    /// None at the same rate: only channels or encoding can change.
    table: Option<Arc<Table>>,
    /// The ratio in lowest terms: `num` input samples per `den` output samples.
    num: usize,
    den: usize,
    /// The first sample held is the first tap of the next output, at phase frac / den.
    frac: usize,
    /// Separate channels so four consecutive taps can load four consecutive samples.
    /// The right channel stays empty for mono.
    hist: [Vec<f32>; 2],
    dither: Dither,
}

/// The highest rate converted: DXD's double, the highest a song comes in.
pub(crate) const MOST_HZ: i32 = 768_000;

impl Resampler {
    pub fn new(tables: &mut Tables, in_rate: i32, in_ch: i32, out_rate: i32, out_ch: i32) -> Option<Resampler> {
        if in_rate <= 0 || out_rate <= 0 || in_rate > MOST_HZ || out_rate > MOST_HZ {
            return None;
        }
        if !matches!(in_ch, 1 | 2) || !matches!(out_ch, 1 | 2) {
            return None;
        }
        let g = gcd(in_rate as u64, out_rate as u64) as usize;
        let table = (in_rate != out_rate).then(|| tables.get(in_rate as u32, out_rate as u32));
        let ch = in_ch.min(out_ch) as usize;
        let taps = table.as_ref().map_or(1, |t| t.taps);
        let mut r = Resampler {
            in_ch: in_ch as usize,
            out_ch: out_ch as usize,
            ch,
            table,
            num: in_rate as usize / g,
            den: out_rate as usize / g,
            frac: 0,
            hist: std::array::from_fn(|c| if c < ch { Vec::with_capacity(taps + INPUT_BLOCK) } else { Vec::new() }),
            dither: Dither::new(),
        };
        r.reset();
        Some(r)
    }

    /// Back to where [`Resampler::new`] starts, keeping the table and the buffer's memory.
    pub fn reset(&mut self) {
        let lead = self.latency_frames().saturating_sub(1);
        self.frac = 0;
        for h in &mut self.hist[..self.ch] {
            h.clear();
            h.resize(lead, 0.0);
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
        let (wi, wo) = (in_enc.width() * self.in_ch, out_enc.width() * self.out_ch);
        let n = input.len() / wi;
        if self.table.is_none() && self.in_ch == self.out_ch && in_enc == out_enc {
            let bytes = n * wi;
            output.get_mut(..bytes)?.copy_from_slice(&input[..bytes]);
            return Some((bytes, bytes));
        }
        // Check the whole request before changing any history or dither state. The engine can retry.
        let made = self.can_make(n)?;
        if made > output.len() / wo {
            return None;
        }
        let mut output = &mut output[..made * wo];
        for block in input[..n * wi].chunks(INPUT_BLOCK * wi) {
            let count = if n <= INPUT_BLOCK { made } else { self.can_make(block.len() / wi)? };
            match in_enc {
                Encoding::Float => self.keep(block.as_chunks::<4>().0, f32::from_le_bytes),
                Encoding::Pcm16 => self.keep(block.as_chunks::<2>().0, |b| i16::from_le_bytes(b) as f32 / 32768.0),
            }
            let (dst, rest) = output.split_at_mut(count * wo);
            self.render(dst, out_enc);
            output = rest;
        }
        Some((n * wi, made * wo))
    }

    // Output k fits while (frac + k * num) / den is below the number of complete windows.
    fn can_make(&self, n: usize) -> Option<usize> {
        let taps = self.table.as_ref().map_or(1, |t| t.taps);
        let starts = (self.hist[0].len() + n).saturating_sub(taps - 1);
        (starts as u128 * self.den as u128).saturating_sub(self.frac as u128).div_ceil(self.num as u128).try_into().ok()
    }

    fn keep<const W: usize>(&mut self, input: &[[u8; W]], load: impl Fn([u8; W]) -> f32) {
        let [l, r] = &mut self.hist;
        if self.in_ch == 1 {
            l.extend(input.iter().map(|&b| load(b)));
        } else if self.ch == 1 {
            l.extend(input.as_chunks::<2>().0.iter().map(|f| (load(f[0]) + load(f[1])) * 0.5));
        } else {
            let frames = input.as_chunks::<2>().0;
            l.extend(frames.iter().map(|f| load(f[0])));
            r.extend(frames.iter().map(|f| load(f[1])));
        }
    }

    fn render(&mut self, output: &mut [u8], enc: Encoding) {
        let mut start = 0;
        let (step, rem) = (self.num / self.den, self.num % self.den);
        let stride = self.out_ch * enc.width();
        let mut frames = [[0f32; 2]; OUTPUT_BLOCK];
        for dst in output.chunks_mut(OUTPUT_BLOCK * stride) {
            let frames = &mut frames[..dst.len() / stride];
            if let Some(t) = &self.table {
                let mut next = || {
                    let pos = (start, self.frac);
                    start += step;
                    self.frac += rem;
                    if self.frac >= self.den {
                        self.frac -= self.den;
                        start += 1;
                    }
                    pos
                };
                if t.phases == self.den {
                    // Two successive outputs, each with its own exact row.
                    let (pairs, tail) = frames.as_chunks_mut::<2>();
                    for pair in pairs {
                        *pair = t.pair(&self.hist, next(), next());
                    }
                    if let [frame] = tail {
                        let pos = next();
                        *frame = t.pair(&self.hist, pos, pos)[0];
                    }
                } else {
                    // Two adjacent rows over the same input for one interpolated output.
                    for frame in frames.iter_mut() {
                        let (i, frac) = next();
                        let place = frac as f64 * t.phases as f64 / self.den as f64;
                        let p = place as usize;
                        let w = (place - p as f64) as f32;
                        let [a, b] = t.pair(&self.hist, (i, p), (i, p + 1));
                        *frame = std::array::from_fn(|c| a[c] + w * (b[c] - a[c]));
                    }
                }
            } else {
                for frame in frames.iter_mut() {
                    frame[0] = self.hist[0][start];
                    if self.ch == 2 {
                        frame[1] = self.hist[1][start];
                    }
                    start += 1;
                }
            }
            self.write(frames, dst, enc);
        }
        // The last step advances by at most one window, leaving fewer than taps samples.
        for h in &mut self.hist[..self.ch] {
            h.drain(..start);
        }
    }

    fn write(&mut self, frames: &[[f32; 2]], dst: &mut [u8], enc: Encoding) {
        match (enc, self.ch) {
            (Encoding::Float, 2) => {
                for (bytes, sample) in dst.as_chunks_mut::<4>().0.iter_mut().zip(frames.as_flattened()) {
                    *bytes = sample.to_le_bytes();
                }
            }
            (Encoding::Pcm16, 2) => {
                let mut pairs = [[0f64; 2]; OUTPUT_BLOCK];
                for (pair, frame) in pairs.iter_mut().zip(frames) {
                    *pair = frame.map(|v| v.clamp(-1.0, 1.0) as f64);
                }
                self.dither.stereo_to_i16(&pairs[..frames.len()], dst.as_chunks_mut::<2>().0.as_chunks_mut::<2>().0, i16::to_le_bytes);
            }
            (Encoding::Float, _) => {
                for (samples, frame) in dst.as_chunks_mut::<4>().0.chunks_exact_mut(self.out_ch).zip(frames) {
                    samples.fill(frame[0].to_le_bytes());
                }
            }
            (Encoding::Pcm16, _) => {
                // Dither once so mono spread to stereo stays identical on both sides.
                for (samples, frame) in dst.as_chunks_mut::<2>().0.chunks_exact_mut(self.out_ch).zip(frames) {
                    let q = self.dither.to_i16(0, frame[0].clamp(-1.0, 1.0) as f64);
                    samples.fill(q.to_le_bytes());
                }
            }
        }
    }
}

impl Table {
    /// Evaluate two (input offset, phase) positions together. Independent rows let the CPU
    /// overlap additions without changing the order of the four running sums in either row.
    // Inlining lets adjacent phases share input loads and an odd final frame drop the second sum.
    #[inline(always)]
    fn pair(&self, [left, right]: &[Vec<f32>; 2], a: (usize, usize), b: (usize, usize)) -> [[f32; 2]; 2] {
        let window = |(i, p)| {
            let coef = self.row(p).as_chunks::<4>().0;
            let l = left[i..i + self.taps].as_chunks::<4>().0;
            coef.iter().zip(l)
        };
        let mut l0 = f32x4::ZERO;
        let mut l1 = f32x4::ZERO;
        let mut r0 = f32x4::ZERO;
        let mut r1 = f32x4::ZERO;
        if right.is_empty() {
            for ((&h, &x), (&g, &y)) in window(a).zip(window(b)) {
                l0 = f32x4::from_array(h).mul_add(f32x4::from_array(x), l0);
                l1 = f32x4::from_array(g).mul_add(f32x4::from_array(y), l1);
            }
        } else {
            let stereo = |pos: (usize, usize)| window(pos).zip(right[pos.0..pos.0 + self.taps].as_chunks::<4>().0);
            for (((&h, &xl), &xr), ((&g, &yl), &yr)) in stereo(a).zip(stereo(b)) {
                l0 = f32x4::from_array(h).mul_add(f32x4::from_array(xl), l0);
                r0 = f32x4::from_array(h).mul_add(f32x4::from_array(xr), r0);
                l1 = f32x4::from_array(g).mul_add(f32x4::from_array(yl), l1);
                r1 = f32x4::from_array(g).mul_add(f32x4::from_array(yr), r1);
            }
        }
        let sum = |v: f32x4| {
            let [a, b, c, d] = v.to_array();
            (a + b) + (c + d)
        };
        [[sum(l0), sum(r0)], [sum(l1), sum(r1)]]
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
    fn stereo_matches_independent_channels_across_retries() {
        let (left, right) = (tone(44100, 440.0, 0.1, 0.7), tone(44100, 7777.0, 0.1, 0.3));
        let input: Vec<u8> = left.iter().zip(&right).flat_map(|(&l, &r)| [l as f32, r as f32]).flat_map(f32::to_le_bytes).collect();
        for rate in [48000, 47999] {
            // Reference each side independently, then dither in playback order.
            let l = convert(&left, 44100, rate, left.len());
            let r = convert(&right, 44100, rate, right.len());
            let mut dither = Dither::new();
            let mut expected = Vec::new();
            for (a, b) in l.into_iter().zip(r) {
                expected.push(dither.to_i16(0, a));
                expected.push(dither.to_i16(1, b));
            }
            let mut rs = Resampler::new(&mut Tables::default(), 44100, 2, rate as i32, 2).unwrap();
            let (lead, rest) = input.split_at(rs.latency_frames() * 8);
            assert_eq!(rs.process(lead, Encoding::Float, &mut [], Encoding::Pcm16), Some((lead.len(), 0)));
            let mut out = vec![0; expected.len() * 2];
            let mut made = 0;
            for chunk in rest.chunks(1031 * 8) {
                assert_eq!(rs.process(chunk, Encoding::Float, &mut [], Encoding::Pcm16), None);
                let (read, written) = rs.process(chunk, Encoding::Float, &mut out[made..], Encoding::Pcm16).unwrap();
                assert_eq!(read, chunk.len());
                made += written;
            }
            assert_eq!(shorts_of(&out[..made]), expected, "44100 -> {rate}");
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
        for (a, b) in [(44100u32, 48000u32), (48000, 44100), (96000, 44100), (44100, 96000), (44100, 192000), (192000, 48000), (44100, 47999)] {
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

        // Past the stopband's edge at the lower rate: no aliasing on a downsample, no images on an upsample.
        for (a, b) in [(96000u32, 44100u32), (96000, 48000), (192000, 44100), (96000, 44101), (48000, 44099), (48000, 32000), (44100, 22050)] {
            let mut worst = f64::MIN;
            let top = a as f64 / 2.0;
            let edge = b as f64 * if b >= WIDE_HZ { WIDE_STOP } else { STOP };
            for k in 0..24 {
                let hz = edge + (top - edge) * (k as f64 + 0.5) / 24.0;
                let y = convert(&tone(a, hz, 0.25, 0.5), a, b, 4096);
                let mid = &y[y.len() / 4..y.len() * 3 / 4];
                let rms = (mid.iter().map(|v| v * v).sum::<f64>() / mid.len() as f64).sqrt();
                worst = worst.max(db(rms * 2f64.sqrt() / 0.5));
            }
            eprintln!("{a} -> {b}: the stopband at {worst:.1} dB");
            assert!(worst < -100.0, "{a} -> {b}: {worst:.1} dB gets through");
        }
        // What folds over between the edges stays above the passband: all else is as far down as the stopband.
        // (A higher tone's image past 24 kHz folds over beside it, to 1 - WIDE_STOP of the rate or higher: the
        // passband's edge.)
        for hz in [22_100.0, 23_000.0, 23_700.0] {
            let folded = 44_100.0 - hz;
            let y = convert(&tone(48000, hz, 0.25, 0.5), 48000, 44100, 4096);
            let (amp, rest) = fit(&y, 44100, folded);
            let (through, rest) = (db(amp / 0.5), db(amp * rest / 0.5));
            eprintln!("{hz} Hz folds to {folded} Hz at {through:.1} dB, all else at {rest:.1} dB");
            assert!(folded > 44_100.0 * PASS && rest < -100.0, "{hz} Hz: {rest:.1} dB comes out beside {folded} Hz");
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
}
