//! Three convolutions halve the frequency resolution at each step. Keep
//! one prediction per analysis frame for attacks and syllables. A second
//! path looks across bars at a quarter of that rate, then adds a separate
//! correction for each of the four frames.

use wide::f32x4;

use super::BANDS;

pub(super) const OUTPUTS: usize = 5;
const CHANNELS: usize = 48;
const DILATIONS: [usize; 13] = [1, 1, 2, 4, 8, 16, 32, 1, 2, 4, 8, 16, 32];
pub(super) const CHUNK: usize = 40;
// Compute five adjacent frames and sixteen channels per pass. Updating
// the whole layer together spills accumulators on arm64.
const BATCH: usize = 5;
const _: () = assert!(CHUNK.is_multiple_of(BATCH));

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
        let bias = std::array::from_fn(|_| f32x4::from_array(self.floats()));
        let scale: [f32x4; G] = std::array::from_fn(|_| f32x4::from_array(self.floats()));
        let weights = (0..inputs)
            .map(|_| std::array::from_fn(|i| f32x4::from_array(self.coefficients()) * scale[i]))
            .collect();
        Filter { weights, bias }
    }
}

impl<const GROUPS: usize> Filter<GROUPS> {
    fn batches<'a>(&self, output: &'a mut [f32]) -> impl Iterator<Item = &'a mut [f32]> {
        output.chunks_exact_mut(BATCH * self.bias.len() * 4)
    }

    /// Share a weight load across N neighboring frequencies or times.
    /// Each row covers three time taps, K coefficients per tap.
    #[inline(always)]
    fn convolve<const N: usize, const K: usize, const STEP: usize, const BLOCK: usize, const TAPS: usize>(
        &self,
        rows: [&[f32]; TAPS],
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
                        *v += f32x4::from_array(*x);
                    }
                }
            }
            for (src, kernel) in rows.into_iter().zip(self.weights.as_chunks::<K>().0) {
                let input = &src[..(N - 1) * STEP + K];
                for (i, weights) in kernel.iter().enumerate() {
                    let block = &weights[g..g + BLOCK];
                    for (j, dst) in y.iter_mut().enumerate() {
                        let x = f32x4::splat(input[j * STEP + i]);
                        for (v, &w) in dst.iter_mut().zip(block) {
                            *v = x.mul_add(w, *v);
                        }
                    }
                }
            }
            let rows = output.as_chunks_mut::<4>().0.as_chunks_mut::<GROUPS>().0;
            for (src, dst) in y.iter().zip(rows) {
                for (v, x) in src.iter().zip(&mut dst[g..]) {
                    *x = v.max(f32x4::ZERO).to_array();
                }
            }
        }
    }

    /// A 3 by 4 filter, stride two in frequency. Each input frame has
    /// one empty band at either edge. Pad the result for the next layer.
    fn spatial<const K: usize, const STEP: usize>(&self, x: &[f32], y: &mut [f32], bands: usize, band_pad: usize) {
        let stride = (bands + 1) * STEP;
        let width = (bands + 2 * band_pad) * 4 * GROUPS;
        for (t, out) in y.chunks_exact_mut(width).enumerate() {
            for band in (0..bands).step_by(8) {
                let i = t * stride + band * STEP;
                let j = (band + band_pad) * 4 * GROUPS;
                self.convolve::<8, K, STEP, GROUPS, 3>(
                    [&x[i..], &x[i + stride..], &x[i + 2 * stride..]],
                    None,
                    &mut out[j..j + 32 * GROUPS],
                );
            }
        }
    }

    fn temporal<const INPUTS: usize, const RESIDUAL: bool>(&self, x: &[f32], y: &mut [f32], dilation: usize) {
        let offset = dilation * INPUTS;
        for (t, out) in self.batches(y).enumerate() {
            let i = t * BATCH * INPUTS;
            let skip = RESIDUAL.then(|| &x[i + offset..i + offset + BATCH * INPUTS]);
            self.convolve::<BATCH, INPUTS, INPUTS, 4, 3>([&x[i..], &x[i + offset..], &x[i + 2 * offset..]], skip, out);
        }
    }
}

struct Network {
    first: Filter<1>,
    second: Filter<2>,
    third: Filter<2>,
    layers: Vec<Filter<{ CHANNELS / 4 }>>,
    context: Context,
    bias: [f32; OUTPUTS],
    head: [[f32; OUTPUTS]; 2 * CHANNELS],
}

impl Network {
    fn load() -> Self {
        let mut file = Reader(&nori_beat_model::FIRST_PASS);
        let first = file.filter(3 * 4);
        let second = file.filter(3 * 4 * 4);
        let third = file.filter(3 * 4 * 8);
        let layers = (0..DILATIONS.len())
            .map(|i| file.filter(3 * if i == 0 { 64 } else { CHANNELS }))
            .collect();
        let context = Context::load(&mut file);
        let bias = file.floats();
        let scale = file.floats::<OUTPUTS>();
        let head = std::array::from_fn(|_| {
            let row = file.coefficients::<OUTPUTS>();
            std::array::from_fn(|i| row[i] * scale[i])
        });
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
const TOKEN: usize = STRIDE * CHANNELS;
const HIDDEN: usize = 64;
const LOCAL: usize = 6;
const SLOW: [usize; 9] = [1, 2, 4, 8, 16, 32, 1, 2, 4];
const STEPS: usize = CHUNK / STRIDE;
const _: () = assert!(CHUNK.is_multiple_of(STRIDE) && STEPS.is_multiple_of(BATCH));

impl<const GROUPS: usize> Filter<GROUPS> {
    fn project<const WIDTH: usize>(&self, x: &[f32], residual: Option<&[f32]>, y: &mut [f32]) {
        for (t, out) in self.batches(y).enumerate() {
            let at = t * BATCH;
            self.convolve::<BATCH, WIDTH, WIDTH, 4, 1>(
                [&x[at * WIDTH..]],
                residual.map(|s| &s[at * GROUPS * 4..]),
                out,
            );
        }
    }
}

struct Context {
    down: Filter<{ HIDDEN / 4 }>,
    layers: Vec<Filter<{ HIDDEN / 4 }>>,
    up: Filter<{ TOKEN / 4 }>,
    buffers: Vec<Buffer<STEPS>>,
    skip: Box<[f32]>,
}

impl Context {
    fn load(file: &mut Reader<'_>) -> Self {
        let delay = 3 + DILATIONS[..LOCAL].iter().sum::<usize>();
        // An odd number of frames of local context still groups frames
        // 0..4, 4..8, ... from song start, never from a chunk boundary.
        let mut token_delay = delay.div_ceil(STRIDE);
        let mut buffers = Vec::with_capacity(SLOW.len() + 1);
        for d in SLOW {
            buffers.push(Buffer::new(HIDDEN, d, token_delay));
            token_delay += d;
        }
        buffers.push(Buffer::new(HIDDEN, 0, token_delay));
        Self {
            down: file.filter(TOKEN),
            layers: SLOW.iter().map(|_| file.filter(3 * HIDDEN)).collect(),
            up: file.filter(HIDDEN),
            buffers,
            skip: vec![0.; (CHUNK + STRIDE * token_delay - delay) * CHANNELS].into_boxed_slice(),
        }
    }

    fn delay(&self) -> usize {
        self.skip.len() / CHANNELS - CHUNK
    }

    fn apply(&mut self, data: &mut [f32], at: usize, n: usize) {
        let t = at / STRIDE;
        let tokens = n.div_ceil(STRIDE);
        let past = self.skip.len() - data.len();
        self.skip[past..].copy_from_slice(data);
        let mut blocks = self.buffers.iter_mut();
        let mut x = blocks.next().unwrap();
        let offset = past - past % TOKEN;
        self.down.project::<TOKEN>(&self.skip[offset..], None, x.tail());
        x.pad(t, tokens);
        for ((layer, d), y) in self.layers.iter().zip(SLOW).zip(blocks) {
            x.apply(y, t, tokens, |src, dst| layer.temporal::<HIDDEN, true>(src, dst, d));
            x = y;
        }
        self.up.project::<HIDDEN>(&x.data, Some(&self.skip), data);
        let a = x.delay * STRIDE;
        data[..a.saturating_sub(at).min(CHUNK) * CHANNELS].fill(0.);
        data[(a + n).saturating_sub(at).min(CHUNK) * CHANNELS..].fill(0.);
        self.skip.copy_within(data.len().., 0);
    }

    fn discard(&mut self) {
        self.skip.fill(0.);
        for b in &mut self.buffers {
            b.data.fill(0.);
        }
    }
}

pub(super) struct Runner {
    model: Network,
    buffers: Vec<Buffer>,
    fed: usize,
    ready: usize,
    scores: Vec<[f32; OUTPUTS]>,
}

impl Runner {
    pub(super) fn new(capacity: usize) -> Self {
        let model = Network::load();
        let mut buffers = Vec::with_capacity(4 + DILATIONS.len());
        buffers.push(Buffer::new(BANDS + 2, 1, 0));
        buffers.push(Buffer::new(34 * 4, 1, 1));
        buffers.push(Buffer::new(18 * 8, 1, 2));
        let mut delay = 3;
        for (i, dilation) in DILATIONS.into_iter().enumerate() {
            buffers.push(Buffer::new(if i == 0 { 64 } else { CHANNELS }, dilation, delay));
            if i == LOCAL {
                delay += model.context.delay();
            }
            delay += dilation;
        }
        buffers.push(Buffer::new(CHANNELS, 0, delay));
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
        input.apply(first, time, n, |x, y| model.first.spatial::<4, 2>(x, y, 32, 1));
        first.apply(second, time, n, |x, y| model.second.spatial::<16, 8>(x, y, 16, 1));
        second.apply(x, time, n, |x, y| model.third.spatial::<32, 16>(x, y, 8, 0));
        for (i, ((layer, dilation), y)) in model.layers.iter().zip(DILATIONS).zip(buffers).enumerate() {
            x.apply(y, time, n, |src, dst| {
                if i == 0 {
                    layer.temporal::<64, false>(src, dst, dilation);
                } else {
                    layer.temporal::<CHANNELS, true>(src, dst, dilation);
                }
            });
            if i + 1 == LOCAL {
                // Add the local projection while these features are still
                // hot. The same row receives the delayed prediction below.
                let start = y.delay.saturating_sub(time);
                let count = n - self.scores.len();
                for row in y.tail().as_chunks::<CHANNELS>().0.iter().skip(start).take(count) {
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
            .as_chunks::<CHANNELS>()
            .0
            .iter()
            .skip(start)
            .zip(&mut self.scores[self.ready..end])
        {
            for (&value, weights) in row.iter().zip(&model.head[CHANNELS..]) {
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

    pub(super) fn take(&mut self, frames: &[[u8; BANDS]]) -> Vec<[f32; OUTPUTS]> {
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
            Sha256::digest(&nori_beat_model::FIRST_PASS[..]).iter().map(|b| format!("{b:02x}")).collect::<String>(),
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
