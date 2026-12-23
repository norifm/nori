//! Multi-head attention over frequency (8, 16 or 32 bins) or time (1,512 frames).
//! The time axis uses eight rows of scores at once, keeping the softmax over all keys.

use super::{multiply, CHUNK};
use wide::f32x8 as Lane;

pub(super) const HEAD: usize = 32;

// Softmax subtracts its maximum first. Reduce a nonpositive argument by powers of
// two and evaluate exp on [-ln(2)/2, ln(2)/2]. Smaller terms round away in the sum.
#[inline(always)]
fn exp_negative(x: Lane) -> Lane {
    use wide::{bytemuck::cast, i32x8};
    let x = x.fast_max(Lane::splat(-88.0));
    let n = (x * Lane::LOG2_E).round_ties_even();
    let power: Lane = cast((n.fast_trunc_int() + i32x8::splat(127)) << 23);
    let r = n.mul_neg_add(Lane::splat(0.693_359_4), x);
    let r = n.mul_add(Lane::splat(0.000_212_194_44), r);
    let p = Lane::splat(1. / 5040.).mul_add(r, Lane::splat(1. / 720.));
    let p = p.mul_add(r, Lane::splat(1. / 120.));
    let p = p.mul_add(r, Lane::splat(1. / 24.));
    let p = p.mul_add(r, Lane::splat(1. / 6.));
    let p = p.mul_add(r, Lane::splat(0.5));
    let p = p.mul_add(r * r, r);
    (p + Lane::splat(1.)) * power
}

fn softmax(row: &mut [f32]) {
    let (blocks, tail) = row.as_chunks_mut::<8>();
    assert!(tail.is_empty());
    let maxima = blocks.iter().fold(Lane::splat(f32::NEG_INFINITY), |acc, &v| acc.fast_max(Lane::from_array(v)));
    let max = Lane::splat(maxima.to_array().into_iter().fold(f32::NEG_INFINITY, f32::max));
    let scale = Lane::splat(1. / (HEAD as f32).sqrt());
    let mut total = Lane::ZERO;
    for block in blocks.iter_mut() {
        let w = exp_negative((Lane::from_array(*block) - max) * scale);
        total += w;
        *block = w.to_array();
    }
    let inv = Lane::splat(1. / total.reduce_add());
    for block in blocks {
        *block = (Lane::from_array(*block) * inv).to_array();
    }
}

fn rotate(dst: &mut [f32], src: &[f32], rotation: &[(f32, f32)]) {
    for ((to, q), &(sin, cos)) in dst.as_chunks_mut::<2>().0.iter_mut().zip(src.as_chunks::<2>().0.iter()).zip(rotation) {
        to[0] = q[0] * cos - q[1] * sin;
        to[1] = q[1] * cos + q[0] * sin;
    }
}

// Multiply eight rows by eight adjacent columns.
fn tile<const K: usize>(left: &[[f32; K]; 8], right: &[Lane; K]) -> [Lane; 8] {
    let mut result = [Lane::ZERO; 8];
    for (depth, &col) in right.iter().enumerate() {
        for r in 0..8 {
            result[r] = col.mul_add(Lane::splat(left[r][depth]), result[r]);
        }
    }
    result
}

pub(super) struct Attention {
    length: usize,
    query: Vec<f32>,
    key: Vec<f32>,
    value: Vec<f32>,
    out: Vec<f32>,
    scores: Vec<f32>,
    packed_keys: Vec<[Lane; HEAD]>,
    columns: Vec<Lane>,
}

impl Attention {
    pub(super) fn new(length: usize) -> Self {
        let time = length == CHUNK;
        Self {
            length,
            query: vec![0.; length * HEAD],
            key: vec![0.; length * HEAD],
            value: vec![0.; length * HEAD],
            out: vec![0.; length * HEAD],
            scores: vec![0.; length * if time { 8 } else { length }],
            packed_keys: vec![[Lane::ZERO; HEAD]; if time { CHUNK / 8 } else { 0 }],
            columns: vec![Lane::ZERO; if time { CHUNK * HEAD / 8 } else { 0 }],
        }
    }

    fn time(&mut self) {
        // Each group of queries reuses the same packed keys and values.
        let keys = self.key.as_chunks::<HEAD>().0.as_chunks::<8>().0;
        for (key, packed) in keys.iter().zip(&mut self.packed_keys) {
            for (i, dst) in packed.iter_mut().enumerate() {
                *dst = Lane::from_array(std::array::from_fn(|j| key[j][i]));
            }
        }
        let values = self.value.as_chunks::<HEAD>().0;
        for (j, packed) in self.columns.as_chunks_mut::<CHUNK>().0.iter_mut().enumerate() {
            for (row, dst) in values.iter().zip(packed) {
                *dst = Lane::from_array(row.as_chunks::<8>().0[j]);
            }
        }
        let scores: &mut [[f32; CHUNK]; 8] = self.scores.as_chunks_mut::<CHUNK>().0.try_into().expect("one score row for each of the eight queries");
        let queries = self.query.as_chunks::<HEAD>().0.as_chunks::<8>().0;
        let output = self.out.as_chunks_mut::<HEAD>().0.as_chunks_mut::<8>().0;
        for (src, dst) in queries.iter().zip(output) {
            for (i, key) in self.packed_keys.iter().enumerate() {
                for (row, weight) in scores.iter_mut().zip(tile(src, key)) {
                    row.as_chunks_mut::<8>().0[i] = weight.to_array();
                }
            }
            for row in &mut *scores {
                softmax(row);
            }
            for (j, column) in self.columns.as_chunks::<CHUNK>().0.iter().enumerate() {
                for (row, value) in dst.iter_mut().zip(tile(scores, column)) {
                    row.as_chunks_mut::<8>().0[j] = value.to_array();
                }
            }
        }
    }

    fn frequency(&mut self) {
        multiply(&self.query, &self.key, &mut self.scores, HEAD, true);
        for row in self.scores.chunks_exact_mut(self.length) {
            softmax(row);
        }
        multiply(&self.scores, &self.value, &mut self.out, self.length, false);
    }

    pub(super) fn mix(&mut self, qkv: &[f32], gates: &[f32], channels: usize, rotation: &[(f32, f32)]) -> Vec<f32> {
        let heads = channels / HEAD;
        let mut mixed = vec![0.; qkv.len() / 3];
        for (seq, data) in qkv.chunks_exact(3 * channels * self.length).enumerate() {
            for head in 0..heads {
                let j = head * HEAD;
                for (i, row) in data.chunks_exact(3 * channels).enumerate() {
                    let at = i * HEAD;
                    let rotation = &rotation[at / 2..(at + HEAD) / 2];
                    rotate(&mut self.query[at..at + HEAD], &row[j..j + HEAD], rotation);
                    rotate(&mut self.key[at..at + HEAD], &row[channels + j..channels + j + HEAD], rotation);
                    self.value[at..at + HEAD].copy_from_slice(&row[2 * channels + j..2 * channels + j + HEAD]);
                }
                if self.length == CHUNK {
                    self.time();
                } else {
                    self.frequency();
                }
                for (i, row) in self.out.as_chunks::<HEAD>().0.iter().enumerate() {
                    let offset = (seq * self.length + i) * heads + head;
                    let gate = gates[offset];
                    for (dst, value) in mixed[offset * HEAD..(offset + 1) * HEAD].iter_mut().zip(row) {
                        *dst = value * gate;
                    }
                }
            }
        }
        mixed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiled_attention_sees_the_first_and_last_key() {
        let mut a = Attention::new(CHUNK);
        for (i, x) in a.query.iter_mut().enumerate() {
            *x = (i as f32 * 0.0017).sin();
            a.key[i] = (i as f32 * 0.03).cos();
            a.value[i] = (i as f32 * 0.0043).sin();
        }
        a.time();
        for i in [0, 7, 8, CHUNK / 2, CHUNK - 1] {
            let query = &a.query[i * HEAD..(i + 1) * HEAD];
            let mut reference = [0.; HEAD];
            let mut sum = 0.;
            for (key, value) in a.key.as_chunks::<HEAD>().0.iter().zip(a.value.as_chunks::<HEAD>().0.iter()) {
                let score: f32 = key.iter().zip(query).map(|(k, q)| k * q).sum();
                let weight = (score / (HEAD as f32).sqrt()).exp();
                sum += weight;
                for (dst, v) in reference.iter_mut().zip(value) {
                    *dst += v * weight;
                }
            }
            for (actual, expected) in a.out[i * HEAD..].iter().zip(reference) {
                assert!((actual - expected / sum).abs() < 1e-5, "query {i}");
            }
        }
    }
}
