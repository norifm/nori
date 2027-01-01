//! A supplied word and the recorded voice vote on the same short time grid.
use super::{
    evidence::{Band, Evidence},
    Sung, KEEP, WIDTH,
};
use std::array;

pub(super) mod cuts;
pub(super) mod finish;

const STEP: f32 = (2000. / super::RATE) as f32;

// 16 channels at each point of the word-by-time grid, one column per
// four letter frames. Quantization scales are per output channel.
const CHANNELS: usize = 16;

struct Bytes<'a>(&'a [u8]);
impl<'a> Bytes<'a> {
    fn take<const N: usize>(&mut self) -> &'a [u8; N] {
        let (bytes, rest) = self.0.split_first_chunk().unwrap();
        self.0 = rest;
        bytes
    }

    fn floats<const N: usize>(&mut self) -> [f32; N] {
        array::from_fn(|_| f32::from_le_bytes(*self.take::<4>()))
    }

    fn map<const N: usize>(&mut self, n: usize) -> Map<N> {
        let bias = self.floats();
        let scale = self.floats::<N>();
        let rows = (0..n)
            .map(|_| {
                let code = self.take::<N>();
                array::from_fn(|j| (code[j] as i8) as f32 * scale[j])
            })
            .collect();
        Map { bias, rows }
    }

    fn norm<const N: usize>(&mut self) -> Norm<N> {
        Norm {
            scale: self.floats(),
            bias: self.floats(),
        }
    }
}

// Reuse one scratch space across every eligible word in a recording.
struct Scratch<const I: usize, const C: usize> {
    input: Vec<[f32; I]>,
    hidden: Vec<[f32; C]>,
    next: Vec<[f32; C]>,
}

impl<const I: usize, const C: usize> Scratch<I, C> {
    fn new(frames: usize) -> Self {
        Self {
            input: vec![[0.; I]; frames],
            hidden: vec![[0.; C]; frames],
            next: vec![[0.; C]; frames],
        }
    }
}

// One residual layer has three taps and one pointwise projection.
struct Context<const C: usize> {
    read: Map<C>,
    write: Map<C>,
}

impl<const C: usize> Context<C> {
    fn load(b: &mut Bytes<'_>) -> Self {
        Self {
            read: b.map(C * 3),
            write: b.map(C),
        }
    }

    fn apply(&self, x: &mut [[f32; C]], scratch: &mut [[f32; C]], step: usize) {
        scratch.fill(self.read.bias);
        for (tap, w) in self.read.rows.as_chunks::<C>().0.iter().enumerate() {
            batch(
                &mut scratch[step * 1usize.saturating_sub(tap)..],
                &x[step * tap.saturating_sub(1)..],
                w,
            );
        }
        for v in scratch.as_flattened_mut() {
            *v = v.max(0.);
        }
        for row in x.iter_mut() {
            for (v, b) in row.iter_mut().zip(self.write.bias) {
                *v += b;
            }
        }
        batch(x, scratch, &self.write.rows);
    }
}

struct Map<const N: usize> {
    bias: [f32; N],
    rows: Vec<[f32; N]>,
}

// Avoid a software fused operation on targets without vector FMA.
#[inline(always)]
fn accumulate(value: f32, weight: f32, sum: f32) -> f32 {
    if cfg!(any(
        target_feature = "fma",
        all(target_arch = "aarch64", target_feature = "neon")
    )) {
        value.mul_add(weight, sum)
    } else {
        sum + value * weight
    }
}

fn add<const N: usize>(out: &mut [f32; N], input: &[f32], weights: &[[f32; N]]) {
    for (&x, row) in input.iter().zip(weights) {
        for j in 0..N {
            out[j] = accumulate(x, row[j], out[j]);
        }
    }
}

// Eight consecutive inputs share each weight load. Process eight outputs
// at a time so the compiler can keep the partial sums in vector registers.
fn batch<const N: usize, const I: usize>(out: &mut [[f32; N]], input: &[[f32; I]], w: &[[f32; N]]) {
    const {
        assert!(N.is_multiple_of(8));
    }
    let count = out.len().min(input.len());
    let (a, t) = input[..count].as_chunks::<8>();
    let (b, y) = out[..count].as_chunks_mut::<8>();
    for (x, r) in a.iter().zip(b) {
        for j in (0..N).step_by(8) {
            let mut cells =
                std::array::from_fn::<_, 8, _>(|k| *r[k][j..].first_chunk::<8>().unwrap());
            for (i, col) in w[..I].iter().enumerate() {
                let v = col[j..].first_chunk::<8>().unwrap();
                for k in 0..8 {
                    for d in 0..8 {
                        cells[k][d] = accumulate(x[k][i], v[d], cells[k][d]);
                    }
                }
            }
            for k in 0..8 {
                r[k][j..j + 8].copy_from_slice(&cells[k]);
            }
        }
    }
    for (v, u) in y.iter_mut().zip(t) {
        add(v, u, w);
    }
}

impl<const N: usize> Map<N> {
    fn apply(&self, input: &[f32]) -> [f32; N] {
        debug_assert_eq!(self.rows.len(), input.len());
        let mut out = self.bias;
        add(&mut out, input, &self.rows);
        out
    }

    fn sequence<const I: usize>(&self, x: &[[f32; I]], active: bool) -> Vec<[f32; N]> {
        let radius = self.rows.len() / I / 2;
        let mut y = vec![self.bias; x.len()];
        for (tap, w) in self.rows.as_chunks::<I>().0.iter().enumerate() {
            if tap.abs_diff(radius) >= x.len() {
                continue;
            }
            let start = radius.saturating_sub(tap);
            let off = tap.saturating_sub(radius);
            batch(&mut y[start..], &x[off..], w);
        }
        if active {
            silu(y.as_flattened_mut());
        }
        y
    }
}

struct Norm<const N: usize> {
    scale: [f32; N],
    bias: [f32; N],
}

impl<const N: usize> Norm<N> {
    fn apply(&self, x: &[f32; N]) -> [f32; N] {
        array::from_fn(|j| x[j] * self.scale[j] + self.bias[j])
    }
}

// Evaluate exp(z) as 2^k times a small polynomial on [-ln(2)/2, ln(2)/2].
// Splitting ln(2) keeps the remainder accurate even without a fused multiply.
// This lets the compiler vectorize the millions of activations in a song.
fn silu(x: &mut [f32]) {
    for v in x {
        let z = (-*v).clamp(-84., 84.);
        let k = (z * std::f32::consts::LOG2_E).round_ties_even();
        let power = f32::from_bits(((k as i32 + 127) as u32) << 23);
        let r = accumulate(k, -0.693_359_4, z);
        let r = accumulate(k, 0.000_212_194_44, r);
        let a = accumulate(r, 1. / 5040., 1. / 720.);
        let a = accumulate(r, a, 1. / 120.);
        let a = accumulate(r, a, 1. / 24.);
        let a = accumulate(r, a, 1. / 6.);
        let a = accumulate(r, a, 0.5);
        let a = accumulate(r, a, 1.);
        let a = accumulate(r, a, 1.);
        *v /= 1. + power * a;
    }
}

fn normalize(x: &mut [f32]) {
    for head in x.as_chunks_mut::<16>().0 {
        let inv = 1. / head.iter().map(|v| v * v).sum::<f32>().sqrt().max(1.0e-12);
        for v in head {
            *v *= inv;
        }
    }
}

struct Block {
    norm: Norm<CHANNELS>,
    time: Map<CHANNELS>,
    word: Map<CHANNELS>,
    dilation: usize,
}

impl Block {
    fn across(
        &self,
        input: &[[f32; CHANNELS]],
        scratch: &mut [[f32; CHANNELS]],
        output: &mut [[f32; CHANNELS]],
    ) {
        for (out, x) in scratch.iter_mut().zip(input) {
            *out = self.norm.apply(x);
        }
        let d = self.dilation;
        output.fill(self.time.bias);
        for k in 0usize..5 {
            if k.abs_diff(2) * d >= input.len() {
                continue;
            }
            let start = 2usize.saturating_sub(k) * d;
            let off = k.saturating_sub(2) * d;
            batch(
                &mut output[start..],
                &scratch[off..],
                &self.time.rows[CHANNELS * k..],
            );
        }
        silu(output.as_flattened_mut());
    }

    fn along(
        &self,
        row: &mut [[f32; CHANNELS]],
        neighbors: &[Vec<[f32; CHANNELS]>; 3],
        origins: &[i32],
        i: usize,
    ) {
        // The three words need not have identical search windows. Align each
        // neighbor to the same instant before adding its contribution.
        for k in 0..3 {
            let Some(other) = (i + k).checked_sub(1).filter(|&j| j < origins.len()) else {
                continue;
            };
            let delta = origins[i] - origins[other];
            let left = (-delta).max(0) as usize;
            let right = delta.max(0) as usize;
            if left >= row.len() || right >= row.len() {
                continue;
            }
            let weights = &self.word.rows[CHANNELS * k..];
            let near = &neighbors[other % 3];
            batch(&mut row[left..], &near[right..], weights);
        }
        for out in row {
            for (v, b) in out.iter_mut().zip(&self.word.bias) {
                *v += b;
            }
        }
    }
}

pub(super) struct Query {
    pub letters: [u8; 16],
    pub context: [f32; 8],
    pub start: i32,
}

pub(super) struct Clock {
    state: Map<40>,
    encode: Map<72>,
    audio1: Map<80>,
    audio2: Map<80>,
    audio3: Map<72>,
    alphabet: [[f32; 12]; 29],
    text1: Map<96>,
    text2: Map<64>,
    layout: Map<64>,
    language1: Map<64>,
    language2: Map<64>,
    compress: Map<32>,
    project: Map<8>,
    grid: Map<CHANNELS>,
    blocks: Vec<Block>,
    norm: Norm<CHANNELS>,
    head: Map<2>,
}

struct Sound {
    code: Vec<[f32; 72]>,
    peaks: Vec<[f32; 29]>,
}

impl Clock {
    pub(super) fn load() -> Self {
        let mut b = Bytes(nori_beat_model::word_starts());
        let model = Self {
            state: b.map(192),
            encode: b.map(168 + 40),
            audio1: b.map(72 * 3),
            audio2: b.map(80 * 5),
            audio3: b.map(80 * 5),
            alphabet: array::from_fn(|_| b.floats()),
            text1: b.map(192),
            text2: b.map(96),
            layout: b.map(8),
            language1: b.map(64 * 3),
            language2: b.map(64 * 3),
            compress: b.map(96),
            project: b.map(32),
            grid: b.map(40),
            blocks: [1, 2, 4, 8, 13, 4, 1]
                .into_iter()
                .map(|dilation| Block {
                    norm: b.norm(),
                    time: b.map(5 * CHANNELS),
                    word: b.map(3 * CHANNELS),
                    dilation,
                })
                .collect(),
            norm: b.norm(),
            head: b.map(CHANNELS),
        };
        assert!(b.0.is_empty());
        model
    }

    // Two event frames and the pooled activations from the letter
    // encoder describe one time step. Round to the same bytes used during
    // training, duplicating an unpaired final frame.
    fn hear(&self, sung: &Sung) -> Sound {
        // The three time filters need 1, 2 and 2 neighboring frames.
        // Keep only their output for the full song.
        const PIECE: usize = 1024;
        const EDGE: usize = 1 + 2 + 2;
        let n = sung.word_features.len();
        if n <= PIECE {
            return self.frames(sung, 0, n);
        }
        let mut code = Vec::with_capacity(n);
        let mut peaks = Vec::with_capacity(n);
        for first in (0..n).step_by(PIECE) {
            let last = (first + PIECE).min(n);
            let low = first.saturating_sub(EDGE);
            let part = self.frames(sung, low, (last + EDGE).min(n));
            let keep = first - low..last - low;
            code.extend_from_slice(&part.code[keep.clone()]);
            peaks.extend_from_slice(&part.peaks[keep]);
        }
        Sound { code, peaks }
    }

    fn frames(&self, sung: &Sung, first: usize, end: usize) -> Sound {
        let mut peaks = Vec::with_capacity(end - first);
        let mut hidden = Vec::with_capacity(end - first);
        for i in first..end {
            let pair = &sung.word_features[i];
            let mut row = [0.; 168];
            let mut peak = [0f32; 29];
            for (k, block) in row.as_chunks_mut::<84>().0.iter_mut().enumerate() {
                let t = (i * 2 + k).min(sung.events.len() - 1);
                for (j, &x) in sung.letters[2 * t..2 * t + 2]
                    .as_flattened()
                    .iter()
                    .enumerate()
                {
                    let code = (127. * (0.3 * x.clamp(-32., 0.)).exp()).round_ties_even();
                    peak[j % 29] = peak[j % 29].max(code / 127.);
                    block[j] = code / 32.;
                }
                for (v, &x) in block[58..60].iter_mut().zip(&sung.events[t]) {
                    *v = (16. * x).round_ties_even().clamp(-127., 127.) / 24.;
                }
                for (v, &x) in block[60..].iter_mut().zip(&sung.acoustic[t]) {
                    *v = x as f32 / 24.;
                }
            }
            peaks.push(peak);
            let mut y = self.encode.bias;
            add(&mut y, &row, &self.encode.rows);
            let state = self.state.apply(&pair.map(|x| x as f32 / 16.));
            add(&mut y, &state, &self.encode.rows[168..]);
            silu(&mut y);
            hidden.push(y);
        }
        let first = self.audio1.sequence(&hidden, true);
        drop(hidden);
        let second = self.audio2.sequence(&first, true);
        drop(first);
        let mut code = self.audio3.sequence(&second, false);
        for x in &mut code {
            normalize(&mut x[..64]);
        }
        Sound { code, peaks }
    }

    fn words(&self, input: &[Query]) -> Vec<[f32; 64]> {
        let mut words: Vec<_> = input
            .iter()
            .map(|word| {
                let x = word.letters.map(|i| self.alphabet[i as usize]);
                let mut y = self.text1.apply(x.as_flattened());
                silu(&mut y);
                let mut embedding = self.text2.apply(&y);
                add(&mut embedding, &word.context, &self.layout.rows);
                embedding
            })
            .collect();
        let context = self
            .language2
            .sequence(&self.language1.sequence(&words, true), false);
        for (y, extra) in words.iter_mut().zip(&context) {
            for (x, u) in y.iter_mut().zip(extra) {
                *x += u;
            }
            normalize(y);
        }
        words
    }

    fn initial(
        &self,
        sound: &Sound,
        word: &Query,
        key: &[f32; 64],
        band: &Band,
        origin: i32,
        row: &mut [[f32; CHANNELS]],
    ) {
        let mut anchors = [[0f32; 8]; WIDTH];
        for (&time, landmark) in band.time.iter().zip(&band.feature) {
            if time < 0 {
                continue;
            }
            let point = time as f32 * 0.25 - origin as f32;
            let mut middle = self.compress.apply(&landmark.map(|v| v as f32 / 30.));
            silu(&mut middle);
            let vector = self.project.apply(&middle);
            for j in (point as i32 - 8).max(0)..(point as i32 + 9).min(row.len() as i32) {
                let delta = (j as f32 - point) / 1.2;
                let w = (-0.5 * delta * delta).exp();
                for (x, u) in anchors[j as usize].iter_mut().zip(vector) {
                    *x += w * u;
                }
            }
        }
        for (j, out) in row.iter_mut().enumerate() {
            let t = origin + j as i32;
            let mut evidence = [0f32; 40];
            if let Some(code) = sound.code.get(t as usize) {
                for (k, y) in evidence[..4].iter_mut().enumerate() {
                    let mut sum = 0.;
                    for d in k * 16..k * 16 + 16 {
                        sum += key[d] * code[d];
                    }
                    *y = sum * 4.25;
                }
                evidence[4..12].copy_from_slice(&code[64..]);
                for i in 0..3 {
                    let symbol = word.letters[i] as usize;
                    if symbol != 0 {
                        let p = sound.peaks[t as usize][symbol];
                        evidence[12 + i] = p;
                        evidence[15 + i] = (p * 6.).min(1.);
                    }
                }
            }
            let delta = t as f32 - word.start as f32 * 0.25;
            for (i, width) in [1.2, 3.8, 14., 48.].into_iter().enumerate() {
                evidence[18 + i] = (-delta.abs() / width).exp();
            }
            evidence[22] = (delta / 40.).clamp(-1., 1.);
            evidence[23] = 1.;
            evidence[24..32].copy_from_slice(&anchors[j]);
            evidence[32..].copy_from_slice(&word.context);
            *out = self.grid.apply(&evidence);
        }
    }

    pub(super) fn predict(
        &self,
        sung: &Sung,
        text: &[Query],
        evidence: &Evidence<'_>,
        mut emit: impl FnMut(usize, i32, &[[f32; 2]; KEEP]),
    ) {
        let sound = self.hear(sung);
        let words = self.words(text);
        let origins: Vec<_> = text
            .iter()
            .map(|word| {
                (word.start / 4 - WIDTH as i32 / 2)
                    .clamp(0, sound.code.len().saturating_sub(WIDTH) as i32)
            })
            .collect();

        // The vertical filter reads only the two adjacent words. Each stage
        // trails its input by one word so the scratch space has a fixed size.
        let depth = self.blocks.len();
        let zeros = || vec![[0.; CHANNELS]; WIDTH];
        let mut live: Vec<_> = (0..=depth).map(|_| zeros()).collect();
        let mut recent: Vec<[_; 3]> = (0..depth).map(|_| array::from_fn(|_| zeros())).collect();
        let mut scratch = zeros();
        let slot = |i: usize| i % (depth + 1);
        for at in 0..words.len() + depth {
            if at < words.len() {
                self.initial(
                    &sound,
                    &text[at],
                    &words[at],
                    &evidence.band(at),
                    origins[at],
                    &mut live[slot(at)],
                );
            }
            for (stage, block) in self.blocks.iter().enumerate() {
                let Some(i) = at.checked_sub(stage) else {
                    break;
                };
                let neighbors = &mut recent[stage];
                if i < words.len() {
                    block.across(&live[slot(i)], &mut scratch, &mut neighbors[i % 3]);
                }
                if i > 0 && i <= words.len() {
                    block.along(&mut live[slot(i - 1)], neighbors, &origins, i - 1);
                }
            }
            if at < depth {
                continue;
            }
            let i = at - depth;
            let row = &live[slot(i)];
            let begin = (text[i].start / 4 - origins[i] - KEEP as i32 / 2)
                .clamp(0, (WIDTH - KEEP) as i32) as usize;
            let scores = array::from_fn(|j| {
                let x = &row[begin + j];
                if origins[i] as usize + begin + j >= sound.code.len() {
                    return [-10000., 0.];
                }
                let mut y = self.norm.apply(x);
                silu(&mut y);
                self.head.apply(&y)
            });
            emit(i, origins[i] + begin as i32, &scores);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activation_matches_the_reference_across_the_saturation_region() {
        let input: Vec<_> = (-12000..=12000).map(|k| k as f32 * 0.01).collect();
        let mut output = input.clone();
        silu(&mut output);
        for (x, y) in input.into_iter().zip(output) {
            let expected = x / (1. + (-x).exp());
            assert!((y - expected).abs() <= 0.000_001 * (expected.abs() + 1.));
        }
    }

    #[test]
    fn frame_windows_preserve_the_whole_song_at_both_seams_and_the_odd_tail() {
        let n = 4201usize;
        let mut state = 17u32;
        let mut next = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state >> 24) as i8
        };
        let sung = Sung {
            letters: (0..2 * n)
                .map(|_| array::from_fn(|_| -(next() as f32).abs() / 8.))
                .collect(),
            events: (0..n)
                .map(|_| array::from_fn(|_| next() as f32 / 16.))
                .collect(),
            acoustic: (0..n).map(|_| array::from_fn(|_| next())).collect(),
            word_features: (0..n.div_ceil(2))
                .map(|_| array::from_fn(|_| next().max(0)))
                .collect(),
        };
        let clock = Clock::load();
        let whole = clock.frames(&sung, 0, sung.word_features.len());
        let joined = clock.hear(&sung);
        assert_eq!(whole.code.len(), joined.code.len());
        assert_eq!(whole.peaks.len(), joined.peaks.len());
        for (a, b) in whole.code.iter().zip(joined.code) {
            assert_eq!(a, &b);
        }
        for (a, b) in whole.peaks.iter().zip(joined.peaks) {
            assert_eq!(a, &b);
        }
    }

    #[test]
    fn incomplete_tiles_use_the_same_convolution() {
        let rows: Vec<[f32; 16]> = (0..5)
            .map(|i| array::from_fn(|j| (i + j) as f32 / 5.))
            .collect();
        let x: Vec<[f32; 5]> = (0..19)
            .map(|i| array::from_fn(|j| (i + 3 * j) as f32 / 7.))
            .collect();
        let mut output = vec![[0.125; 16]; 20];
        let mut expected = output.clone();
        batch(&mut output, &x, &rows);
        for (row, data) in expected.iter_mut().zip(x) {
            add(row, &data, &rows);
        }
        assert_eq!(output, expected);
    }
}
