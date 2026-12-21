//! Four attention layers on the quarter-rate stream. The input projections
//! include the learned scale and offset of the preceding normalization.

use super::{f32x4, Filter, Reader, BATCH, STEPS};
use core::ops::Range;

const HIDDEN: usize = 160;
pub(super) const WINDOW: usize = 256;
const ADVANCE: usize = WINDOW / 2;
// While emitting the last token of a window, the reader has already
// seen the next window. Keep both plus the incoming chunk.
const HISTORY: usize = 2 * WINDOW + STEPS;
const HEAD: usize = HIDDEN / 4;
const PADDED: usize = WINDOW.div_ceil(BATCH) * BATCH;
const LAYERS: usize = 4;
const _: () = assert!(HIDDEN.is_multiple_of(16));

struct Block {
    qkv: Filter<{ 3 * HIDDEN / 4 }>,
    output: Filter<{ HIDDEN / 4 }>,
    expand: Filter<{ 3 * HIDDEN / 4 }>,
    reduce: Filter<{ HIDDEN / 4 }>,
}

pub(super) struct Attention {
    layers: Vec<Block>,
    history: Box<[[f32; HIDDEN]]>,
    cache: Option<(usize, usize)>,
    phases: Box<[[f32; HEAD]]>,
    state: Box<[f32]>,
    buffer: Box<[f32]>,
    scratch: Box<[f32]>,
    mixed: Box<[f32]>,
}

impl Attention {
    pub(super) fn new(file: &mut Reader<'_>) -> Self {
        let layers = (0..LAYERS)
            .map(|_| Block {
                qkv: file.filter(HIDDEN),
                output: file.filter(HIDDEN),
                expand: file.filter(HIDDEN),
                reduce: file.filter(3 * HIDDEN),
            })
            .collect();
        let phases = (0..WINDOW)
            .map(|t| {
                let mut row = [0.; HEAD];
                for i in 0..HEAD / 2 {
                    let rate = 1000f32.powf(-((2 * i) as f32) / HEAD as f32);
                    (row[i + HEAD / 2], row[i]) = (t as f32 * rate).sin_cos();
                }
                row
            })
            .collect();
        Self {
            layers,
            phases,
            cache: None,
            history: vec![[0.; HIDDEN]; HISTORY].into_boxed_slice(),
            state: vec![0.; PADDED * HIDDEN].into_boxed_slice(),
            buffer: vec![0.; PADDED * HIDDEN].into_boxed_slice(),
            scratch: vec![0.; PADDED * HIDDEN * 3].into_boxed_slice(),
            mixed: vec![0.; PADDED * HIDDEN].into_boxed_slice(),
        }
    }

    pub(super) fn reset(&mut self) {
        self.history.fill([0.; HIDDEN]);
        self.cache = None;
    }

    pub(super) fn apply(&mut self, data: &mut [f32], t: usize, delay: usize, n: usize) {
        for (i, x) in data.as_chunks_mut::<HIDDEN>().0.iter_mut().enumerate() {
            if let Some(at) = (t + i).checked_sub(delay).filter(|at| *at < n) {
                self.history[at % HISTORY] = *x;
            }
            let Some(at) = (t + i).checked_sub(delay + WINDOW).filter(|at| *at < n) else {
                x.fill(0.);
                continue;
            };
            // Keep the center half of each window. Slide the first and
            // last windows against the ends so real context fills them.
            let start = (at / ADVANCE * ADVANCE).saturating_sub(WINDOW / 4).min(n.saturating_sub(WINDOW));
            let count = WINDOW.min(n);
            if self.cache != Some((start, count)) {
                let first = at - start;
                // The last window serves the entire tail, which can extend
                // past the next regular advance.
                let end = if start + count == n { count } else { first + ADVANCE };
                self.process(start, count, first..end);
                self.cache = Some((start, count));
            }
            x.copy_from_slice(&self.state[(at - start) * HIDDEN..][..HIDDEN]);
        }
    }

    fn process(&mut self, start: usize, n: usize, keep: Range<usize>) {
        let pad = n.div_ceil(BATCH) * BATCH;
        let x = &mut self.state[..pad * HIDDEN];
        for (i, row) in x.as_chunks_mut::<HIDDEN>().0.iter_mut().enumerate() {
            if i >= n {
                row.fill(0.);
            } else {
                *row = self.history[(start + i) % HISTORY];
            }
        }
        let y = &mut self.buffer[..pad * HIDDEN];
        let temp = &mut self.scratch[..pad * HIDDEN * 3];
        let joined = &mut self.mixed[..pad * HIDDEN];
        for (depth, layer) in self.layers.iter().enumerate() {
            normalize(x, y);
            layer.qkv.project::<{ HIDDEN / 4 }, false>(y, None, temp);
            let qkv = &mut temp.as_chunks_mut::<{ 3 * HIDDEN }>().0[..n];
            for (row, phase) in qkv.iter_mut().zip(&self.phases) {
                for head in row[..2 * HIDDEN].as_chunks_mut::<HEAD>().0 {
                    for i in 0..HEAD / 2 {
                        let (a, b) = (head[i], head[i + HEAD / 2]);
                        let (c, s) = (phase[i], phase[i + HEAD / 2]);
                        head[i] = a * c - b * s;
                        head[i + HEAD / 2] = a * s + b * c;
                    }
                }
            }
            // The last layer still needs all keys and values. Compute its
            // outputs only for batches that include a returned frame.
            let rows = if depth + 1 == LAYERS { keep.clone() } else { 0..n };
            let lo = rows.start / BATCH * BATCH;
            let hi = rows.end.next_multiple_of(BATCH);
            let x = &mut x[lo * HIDDEN..hi * HIDDEN];
            let y = &mut y[..x.len()];
            for (row, dst) in qkv[lo..hi.min(n)].iter().zip(joined.as_chunks_mut::<HIDDEN>().0) {
                mix_heads(qkv, row, dst);
            }
            let temp = &mut temp[..3 * x.len()];
            layer.output.project::<{ HIDDEN / 4 }, false>(joined, Some(x), y);
            normalize(y, x);
            layer.expand.project::<{ HIDDEN / 4 }, false>(x, None, temp);
            for v in temp.iter_mut() {
                *v *= 0.5 * (1. + (0.797_884_6 * *v * (1. + 0.044715 * *v * *v)).tanh());
            }
            layer.reduce.project::<{ HIDDEN * 3 / 4 }, false>(temp, Some(y), x);
        }
    }
}

fn mix_heads(rows: &[[f32; HIDDEN * 3]], query: &[f32; HIDDEN * 3], out: &mut [f32; HIDDEN]) {
    const LANES: usize = HEAD / 4;
    for h in (0..HIDDEN).step_by(HEAD) {
        let q = query[h..h + HEAD].as_chunks::<4>().0;
        let mut scores = [0f32; WINDOW];
        let mut max = f32::NEG_INFINITY;
        for (v, key) in scores.iter_mut().zip(rows) {
            let mut accum = [f32x4::ZERO; 4];
            for (j, a) in key[h + HIDDEN..h + HIDDEN + HEAD].as_chunks::<4>().0.iter().enumerate() {
                accum[j % 4] = f32x4::new(*a).mul_add(f32x4::new(q[j]), accum[j % 4]);
            }
            let sum = accum[0] + accum[1] + accum[2] + accum[3];
            *v = sum.reduce_add() / (HEAD as f32).sqrt();
            max = max.max(*v);
        }
        let mut sum = 0.;
        let mut values = [f32x4::ZERO; LANES];
        for (v, row) in scores.iter().zip(rows) {
            let w = (*v - max).exp();
            sum += w;
            for (dst, a) in values.iter_mut().zip(row[h + 2 * HIDDEN..].as_chunks::<4>().0) {
                *dst = f32x4::splat(w).mul_add(f32x4::new(*a), *dst);
            }
        }
        let scale = f32x4::splat(sum.recip());
        for (dst, v) in out[h..].as_chunks_mut::<4>().0.iter_mut().zip(values) {
            *dst = (v * scale).to_array();
        }
    }
}

fn normalize(x: &[f32], y: &mut [f32]) {
    for (row, out) in x.as_chunks::<HIDDEN>().0.iter().zip(y.as_chunks_mut::<HIDDEN>().0) {
        let mean = row.iter().sum::<f32>() / HIDDEN as f32;
        let var = row.iter().map(|&v| (v - mean) * (v - mean)).sum::<f32>() / HIDDEN as f32;
        let inv = (var + 1e-5).sqrt().recip();
        for (a, b) in row.iter().zip(out) {
            *b = (*a - mean) * inv;
        }
    }
}
