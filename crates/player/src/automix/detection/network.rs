//! Three convolutions halve the frequency resolution at each step. Keep
//! one prediction per analysis frame for attacks and syllables. A second
//! path looks across bars at a quarter of that rate, then adds a separate
//! correction for each of the four frames.

use wide::f32x4;

use super::BANDS;

pub(super) const OUTPUTS: usize = 5;
#[cfg(any(test, feature = "neural-beats"))]
mod attention;
const DILATIONS: [usize; 13] = [1, 1, 2, 4, 8, 16, 32, 1, 2, 4, 8, 16, 32];
pub(super) const CHUNK: usize = 40;
// Compute five adjacent frames and sixteen channels per pass. Updating
// the whole layer together spills accumulators on arm64.
const BATCH: usize = 5;
const _: () = assert!(CHUNK.is_multiple_of(BATCH));
const MODEL: &[u8] = include_bytes!("../../../models/nori.weights");

// The full song uses a small streaming network. At the ends, the optional
// reader reuses the same filters at twice the width, with attention over
// the slower sequence. Each SIMD group contains four channels.
pub(super) type Runner = Stream<48, { 48 / 4 }, { 64 / 4 }, OUTPUTS>;
#[cfg(any(test, feature = "neural-beats"))]
type EndReader = Stream<96, { 96 / 4 }, { 160 / 4 }, 3>;

#[derive(Clone, Copy)]
enum Model {
    Song,
    #[cfg(any(test, feature = "neural-beats"))]
    End,
}

impl Model {
    fn weights(self) -> &'static [u8] {
        match self {
            Self::Song => MODEL,
            #[cfg(any(test, feature = "neural-beats"))]
            Self::End => include_bytes!("../../../models/rhythm.weights"),
        }
    }

    fn dilations(self) -> &'static [usize] {
        match self {
            Self::Song => &[1, 2, 4, 8, 16, 32, 1, 2, 4],
            #[cfg(any(test, feature = "neural-beats"))]
            Self::End => &[1, 2, 4, 8, 16],
        }
    }
}

/// Four output channels per vector. Batch normalization is folded into
/// each kernel, with a separate signed-byte scale for each channel.
struct Filter<const GROUPS: usize> {
    weights: Vec<[f32x4; GROUPS]>,
    bias: [f32x4; GROUPS],
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        let (data, rest) = self.0.split_first_chunk().unwrap();
        self.0 = rest;
        *data
    }

    fn floats<const N: usize>(&mut self) -> [f32; N] {
        std::array::from_fn(|_| f32::from_le_bytes(self.bytes()))
    }

    fn coefficients<const N: usize>(&mut self) -> [f32; N] {
        self.bytes().map(|x| (x as i8) as f32)
    }

    fn filter<const G: usize>(&mut self, inputs: usize) -> Filter<G> {
        let bias = std::array::from_fn(|_| f32x4::new(self.floats()));
        let scale: [f32x4; G] = std::array::from_fn(|_| f32x4::new(self.floats()));
        let weights = (0..inputs)
            .map(|_| std::array::from_fn(|i| f32x4::new(self.coefficients()) * scale[i]))
            .collect();
        Filter { weights, bias }
    }
}

impl<const GROUPS: usize> Filter<GROUPS> {
    fn batches<'a>(&self, output: &'a mut [f32]) -> impl Iterator<Item = &'a mut [f32]> {
        output.chunks_exact_mut(BATCH * self.bias.len() * 4)
    }

    /// Share a weight load across N neighboring frequencies or times.
    /// K counts groups of four coefficients per tap. The spatial filters
    /// take half a kernel step, temporal filters take a full step.
    #[inline(always)]
    fn convolve<const N: usize, const K: usize, const BLOCK: usize, const TAPS: usize, const RELU: bool>(
        &self,
        rows: [&[f32]; TAPS],
        step: usize,
        residual: Option<&[f32]>,
        output: &mut [f32],
    ) {
        const { assert!(GROUPS.is_multiple_of(BLOCK)) };
        for g in (0..GROUPS).step_by(BLOCK) {
            let bias: [f32x4; BLOCK] = self.bias[g..g + BLOCK].try_into().unwrap();
            let mut y = [bias; N];
            if let Some(skip) = residual {
                let rows = skip.as_chunks::<4>().0.as_chunks::<GROUPS>().0;
                for (dst, src) in y.iter_mut().zip(rows) {
                    for (v, x) in dst.iter_mut().zip(&src[g..]) {
                        *v += f32x4::new(*x);
                    }
                }
            }
            let kernels = self.weights.as_chunks::<4>().0.as_chunks::<K>().0;
            for (src, kernel) in rows.into_iter().zip(kernels) {
                let input = &src[..(N - 1) * step + 4 * K];
                for (i, weights) in kernel.as_flattened().iter().enumerate() {
                    let block = &weights[g..g + BLOCK];
                    for (j, dst) in y.iter_mut().enumerate() {
                        let x = f32x4::splat(input[j * step + i]);
                        for (v, &w) in dst.iter_mut().zip(block) {
                            *v = x.mul_add(w, *v);
                        }
                    }
                }
            }
            let rows = output.as_chunks_mut::<4>().0.as_chunks_mut::<GROUPS>().0;
            for (src, dst) in y.iter().zip(rows) {
                for (v, x) in src.iter().zip(&mut dst[g..]) {
                    *x = if RELU { v.max(f32x4::ZERO) } else { *v }.to_array();
                }
            }
        }
    }

    /// A 3 by 4 filter, stride two in frequency. Each input frame has
    /// one empty band at either edge. Pad the result for the next layer.
    fn spatial<const K: usize>(&self, x: &[f32], y: &mut [f32], bands: usize, band_pad: usize) {
        let step = 2 * K;
        let stride = (bands + 1) * step;
        let width = (bands + 2 * band_pad) * 4 * GROUPS;
        for (t, out) in y.chunks_exact_mut(width).enumerate() {
            for band in (0..bands).step_by(8) {
                let i = t * stride + band * step;
                let j = (band + band_pad) * 4 * GROUPS;
                self.convolve::<8, K, GROUPS, 3, true>(
                    [&x[i..], &x[i + stride..], &x[i + 2 * stride..]],
                    step,
                    None,
                    &mut out[j..j + 32 * GROUPS],
                );
            }
        }
    }

    fn temporal<const INPUTS: usize, const RESIDUAL: bool>(&self, x: &[f32], y: &mut [f32], dilation: usize) {
        let step = 4 * INPUTS;
        let offset = dilation * step;
        for (t, out) in self.batches(y).enumerate() {
            let i = t * BATCH * step;
            let skip = RESIDUAL.then(|| &x[i + offset..i + offset + BATCH * step]);
            self.convolve::<BATCH, INPUTS, 4, 3, true>([&x[i..], &x[i + offset..], &x[i + 2 * offset..]], step, skip, out);
        }
    }
}

struct Network<const C: usize, const G: usize, const H: usize, const O: usize> {
    first: Filter<1>,
    second: Filter<2>,
    third: Filter<2>,
    layers: Vec<Filter<G>>,
    context: Context<C, H>,
    bias: [f32; O],
    head: Box<[[f32; O]]>,
}

impl<const C: usize, const G: usize, const H: usize, const O: usize> Network<C, G, H, O> {
    fn load(model: Model) -> Self {
        const { assert!(C == G * 4) };
        let mut file = Reader(model.weights());
        let first = file.filter(3 * 4);
        let second = file.filter(3 * 4 * 4);
        let third = file.filter(3 * 4 * 8);
        let layers = (0..DILATIONS.len())
            .map(|i| file.filter(3 * if i == 0 { 64 } else { C }))
            .collect();
        let context = Context::load(&mut file, model);
        let bias = file.floats();
        let scale = file.floats::<O>();
        let head = (0..2 * C)
            .map(|_| {
                let row = file.coefficients::<O>();
                std::array::from_fn(|i| row[i] * scale[i])
            })
            .collect();
        assert!(file.0.is_empty());
        Self {
            first,
            second,
            third,
            layers,
            context,
            bias,
            head,
        }
    }
}

/// Each layer keeps just enough past frames for its three filter taps.
/// An output at t needs inputs at t-d, t and t+d, so layers add d frames
/// of delay. Only the song boundaries see zero padding.
struct Buffer<const LEN: usize = CHUNK> {
    data: Box<[f32]>,
    stride: usize,
    delay: usize,
}

impl<const LEN: usize> Buffer<LEN> {
    fn new(stride: usize, dilation: usize, delay: usize) -> Self {
        Self {
            data: vec![0.; (LEN + 2 * dilation) * stride].into_boxed_slice(),
            stride,
            delay,
        }
    }

    fn tail(&mut self) -> &mut [f32] {
        let start = self.data.len() - LEN * self.stride;
        &mut self.data[start..]
    }

    fn pad(&mut self, t: usize, n: usize) {
        let begin = self.delay.saturating_sub(t).min(LEN) * self.stride;
        let end = (self.delay + n).saturating_sub(t).min(LEN) * self.stride;
        let dst = self.tail();
        dst[..begin].fill(0.);
        dst[end..].fill(0.);
    }

    fn apply(&mut self, next: &mut Self, time: usize, n: usize, kernel: impl FnOnce(&[f32], &mut [f32])) {
        let start = next.delay.saturating_sub(time).min(LEN) * next.stride;
        let end = (n + next.delay).saturating_sub(time).min(LEN) * next.stride;
        let out = next.tail();
        if start < end {
            kernel(&self.data, out);
        }
        // Padding after every nonlinearity matters. Even a silent input
        // can produce nonzero output from a layer with a learned bias.
        out[..start].fill(0.);
        out[end..].fill(0.);
        self.data.copy_within(LEN * self.stride.., 0);
    }
}

// The long-range path groups four frames into one token. The projected
// residual reconstructs four different corrections at the original rate.
const STRIDE: usize = 4;
const LOCAL: usize = 6;
const STEPS: usize = CHUNK / STRIDE;
const _: () = assert!(CHUNK.is_multiple_of(STRIDE) && STEPS.is_multiple_of(BATCH));

impl<const GROUPS: usize> Filter<GROUPS> {
    fn project<const WIDTH: usize, const RELU: bool>(&self, x: &[f32], residual: Option<&[f32]>, y: &mut [f32]) {
        for (t, out) in self.batches(y).enumerate() {
            let at = t * BATCH;
            self.convolve::<BATCH, WIDTH, 4, 1, RELU>(
                [&x[at * 4 * WIDTH..]],
                4 * WIDTH,
                residual.map(|s| &s[at * GROUPS * 4..]),
                out,
            );
        }
    }
}

// Grouping four frames makes C SIMD groups per token. H counts the
// groups in the compressed representation used by the slower layers.
struct Context<const C: usize, const H: usize> {
    down: Filter<H>,
    layers: Vec<Filter<H>>,
    dilations: &'static [usize],
    #[cfg(any(test, feature = "neural-beats"))]
    attention: Option<attention::Attention>,
    up: Filter<C>,
    buffers: Vec<Buffer<STEPS>>,
    skip: Box<[f32]>,
}

impl<const C: usize, const H: usize> Context<C, H> {
    fn load(file: &mut Reader<'_>, model: Model) -> Self {
        let dilations = model.dilations();
        let hidden = 4 * H;
        let delay = 3 + DILATIONS[..LOCAL].iter().sum::<usize>();
        // An odd number of frames of local context still groups frames
        // 0..4, 4..8, ... from song start, never from a chunk boundary.
        let mut token_delay = delay.div_ceil(STRIDE);
        let mut buffers = Vec::with_capacity(dilations.len() + 1);
        for &d in dilations {
            buffers.push(Buffer::new(hidden, d, token_delay));
            token_delay += d;
        }
        buffers.push(Buffer::new(hidden, 0, token_delay));
        let down = file.filter(STRIDE * C);
        let layers = dilations.iter().map(|_| file.filter(3 * hidden)).collect();
        #[cfg(any(test, feature = "neural-beats"))]
        let attention = match model {
            Model::Song => None,
            Model::End => {
                token_delay += attention::WINDOW;
                Some(attention::Attention::new(file))
            }
        };
        Self {
            down,
            layers,
            dilations,
            #[cfg(any(test, feature = "neural-beats"))]
            attention,
            up: file.filter(hidden),
            buffers,
            skip: vec![0.; (CHUNK + STRIDE * token_delay - delay) * C].into_boxed_slice(),
        }
    }

    fn delay(&self) -> usize {
        self.skip.len() / C - CHUNK
    }

    fn apply(&mut self, data: &mut [f32], at: usize, n: usize) {
        let t = at / STRIDE;
        let tokens = n.div_ceil(STRIDE);
        let past = self.skip.len() - data.len();
        self.skip[past..].copy_from_slice(data);
        let mut blocks = self.buffers.iter_mut();
        let mut x = blocks.next().unwrap();
        let offset = past - past % (STRIDE * C);
        self.down.project::<C, true>(&self.skip[offset..], None, x.tail());
        x.pad(t, tokens);
        for ((layer, &d), y) in self.layers.iter().zip(self.dilations).zip(blocks) {
            x.apply(y, t, tokens, |src, dst| layer.temporal::<H, true>(src, dst, d));
            x = y;
        }
        #[cfg(any(test, feature = "neural-beats"))]
        if let Some(attention) = self.attention.as_mut() {
            attention.apply(&mut x.data, t, x.delay, tokens);
        }
        self.up.project::<H, true>(&x.data, Some(&self.skip), data);
        let a = self.delay() + 3 + DILATIONS[..LOCAL].iter().sum::<usize>();
        data[..a.saturating_sub(at).min(CHUNK) * C].fill(0.);
        data[(a + n).saturating_sub(at).min(CHUNK) * C..].fill(0.);
        self.skip.copy_within(data.len().., 0);
    }

    fn discard(&mut self) {
        self.skip.fill(0.);
        #[cfg(any(test, feature = "neural-beats"))]
        if let Some(attention) = self.attention.as_mut() {
            attention.reset();
        }
        for b in &mut self.buffers {
            b.data.fill(0.);
        }
    }
}

pub(super) struct Stream<const C: usize, const G: usize, const H: usize, const O: usize> {
    model: Network<C, G, H, O>,
    buffers: Vec<Buffer>,
    fed: usize,
    ready: usize,
    scores: Vec<[f32; O]>,
}

impl Runner {
    pub(super) fn new(capacity: usize) -> Self {
        Self::load(capacity, Model::Song)
    }
}

impl<const C: usize, const G: usize, const H: usize, const O: usize> Stream<C, G, H, O> {
    fn load(capacity: usize, profile: Model) -> Self {
        let model = Network::load(profile);
        let mut buffers = Vec::with_capacity(4 + DILATIONS.len());
        buffers.push(Buffer::new(BANDS + 2, 1, 0));
        buffers.push(Buffer::new(34 * 4, 1, 1));
        buffers.push(Buffer::new(18 * 8, 1, 2));
        let mut delay = 3;
        for (i, dilation) in DILATIONS.into_iter().enumerate() {
            buffers.push(Buffer::new(if i == 0 { 64 } else { C }, dilation, delay));
            if i == LOCAL {
                delay += model.context.delay();
            }
            delay += dilation;
        }
        buffers.push(Buffer::new(C, 0, delay));
        Self {
            model,
            buffers,
            fed: 0,
            ready: 0,
            scores: Vec::with_capacity(capacity),
        }
    }

    fn chunk(&mut self, frames: &[[u8; BANDS]], n: usize) {
        let time = self.fed;
        let model = &mut self.model;
        let mut buffers = self.buffers.iter_mut();
        let input = buffers.next().unwrap();
        let data = input.tail();
        data.fill(0.);
        for (frame, row) in frames.iter().zip(data.as_chunks_mut::<{ BANDS + 2 }>().0) {
            for (v, &input) in row[1..].iter_mut().zip(frame) {
                *v = (input as f32 / 24.0 - 3.5) * 0.5;
            }
        }
        let first = buffers.next().unwrap();
        let second = buffers.next().unwrap();
        let mut x = buffers.next().unwrap();
        input.apply(first, time, n, |x, y| model.first.spatial::<1>(x, y, 32, 1));
        first.apply(second, time, n, |x, y| model.second.spatial::<4>(x, y, 16, 1));
        second.apply(x, time, n, |x, y| model.third.spatial::<8>(x, y, 8, 0));
        for (i, ((layer, dilation), y)) in model.layers.iter().zip(DILATIONS).zip(buffers).enumerate() {
            x.apply(y, time, n, |src, dst| {
                if i == 0 {
                    layer.temporal::<16, false>(src, dst, dilation);
                } else {
                    layer.temporal::<G, true>(src, dst, dilation);
                }
            });
            if i + 1 == LOCAL {
                // Add the local projection while these features are still
                // hot. The same row receives the delayed prediction below.
                let start = y.delay.saturating_sub(time);
                let count = n - self.scores.len();
                for row in y.tail().as_chunks::<C>().0.iter().skip(start).take(count) {
                    let mut result = model.bias;
                    for (&value, weights) in row.iter().zip(&model.head) {
                        for (v, w) in result.iter_mut().zip(weights) {
                            *v += value * w;
                        }
                    }
                    self.scores.push(result);
                }
                model.context.apply(y.tail(), time, n);
            }
            x = y;
        }
        let start = x.delay.saturating_sub(time);
        let end = (time + CHUNK).saturating_sub(x.delay).min(n);
        for (row, result) in x
            .data
            .as_chunks::<C>()
            .0
            .iter()
            .skip(start)
            .zip(&mut self.scores[self.ready..end])
        {
            for (&value, weights) in row.iter().zip(&model.head[C..]) {
                for (v, w) in result.iter_mut().zip(weights) {
                    *v += value * w;
                }
            }
        }
        self.ready = end;
        self.fed += CHUNK;
    }

    // Web playback and analysis share one worker. Limit the amount of
    // work done in a single call, even on machines without WebAssembly SIMD.
    pub(super) fn feed(&mut self, frames: &[[u8; BANDS]]) {
        debug_assert_eq!(frames.len(), CHUNK);
        self.chunk(frames, self.fed + CHUNK);
    }

    fn finish(&mut self, frames: &[[u8; BANDS]]) {
        let n = self.fed + frames.len();
        for input in frames.chunks(CHUNK) {
            self.chunk(input, n);
        }
        // Flush the delayed frames. No prediction can see past this song.
        while self.ready < n {
            self.chunk(&[], n);
        }
    }

    pub(super) fn discard(&mut self) {
        for buffer in &mut self.buffers {
            let history = buffer.data.len() - CHUNK * buffer.stride;
            buffer.data[..history].fill(0.);
        }
        self.model.context.discard();
        self.fed = 0;
        self.ready = 0;
        self.scores.clear();
    }

    pub(super) fn take(&mut self, frames: &[[u8; BANDS]]) -> Vec<[f32; O]> {
        self.finish(frames);
        // Keep the reservation for the next streaming analysis.
        let scores = self.scores.clone();
        self.discard();
        scores
    }
}

pub(super) fn logits(frames: &[[u8; BANDS]]) -> Vec<[f32; OUTPUTS]> {
    let mut runner = Runner::new(frames.len());
    runner.finish(frames);
    runner.scores
}

#[cfg(any(test, feature = "neural-beats"))]
pub(in crate::automix) fn rhythm(frames: &[[u8; BANDS]]) -> Vec<[f32; 3]> {
    let mut runner = EndReader::load(frames.len(), Model::End);
    runner.finish(frames);
    runner.scores
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    fn probe(n: usize) -> Vec<[u8; BANDS]> {
        (0..n)
            .map(|t| std::array::from_fn(|b| ((t * 29 + b * 17 + t % 37 * (b / 2)) % 180) as u8))
            .collect()
    }

    #[test]
    fn packed_scores_match_the_exporter_across_chunk_boundaries() {
        assert_eq!(
            format!("{:x}", Sha256::digest(MODEL)),
            "69887335c7db293cf1444b77ad002c465fd81680dd78dcc951efec2fca85ea5d"
        );
        // The independent Python reader evaluates all frames in one pass.
        // Compare every output at a chunk edge, in the middle and at the padded end.
        let scores = logits(&probe(1573));
        assert_eq!(scores.len(), 1573);
        for (frame, expected) in [
            (39, [-3.570511, -1.854163, -2.051437, -3.674952, -0.790597]),
            (766, [-3.780562, -3.711063, -3.765558, -3.853705, -1.13024]),
            (1572, [-3.58034, -1.730939, -1.444936, -3.171576, 0.464475]),
        ] {
            for (actual, target) in scores[frame].into_iter().zip(expected) {
                assert!((actual - target).abs() < 5e-5, "frame {frame}: {actual} vs {target}");
            }
        }
    }

    #[test]
    fn rhythm_matches_export_at_both_sides_of_the_attention_windows() {
        assert_eq!(
            format!("{:x}", Sha256::digest(Model::End.weights())),
            "86fe611f63f5372d94391d484fa9da45a78537e629f8c0c895110a570d011a12"
        );
        let scores = rhythm(&probe(1573));
        assert_eq!(scores.len(), 1573);
        for (frame, expected) in [
            (0, [-1.611925, -1.687556]),
            (511, [-0.996287, -1.911923]),
            (512, [-0.652463, -1.665182]),
            (1023, [-1.151865, -1.246854]),
            (1024, [-0.794285, -1.315796]),
            (1572, [-0.590489, -0.747575]),
        ] {
            for (&actual, target) in scores[frame][1..].iter().zip(expected) {
                assert!((actual - target).abs() < 5e-5, "frame {frame}: {actual} vs {target}");
            }
        }
    }

    #[test]
    fn streaming_matches_offline_across_short_songs_and_reuse() {
        let frames = probe(1573);
        let mut runner = Runner::new(frames.len());
        let capacity = runner.scores.capacity();
        for chunk in &frames.as_chunks::<CHUNK>().0[..10] {
            runner.feed(chunk);
        }
        assert!(!runner.scores.is_empty());
        runner.discard();
        for n in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 1573, 517, 8] {
            let input = &frames[..n];
            let (chunks, tail) = input.as_chunks::<CHUNK>();
            for chunk in chunks {
                runner.feed(chunk);
            }
            assert_eq!(runner.take(tail), logits(input));
            assert_eq!(runner.scores.capacity(), capacity);
        }
    }
}
