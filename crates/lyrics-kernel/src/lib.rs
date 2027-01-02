//! Vectorized alignment (Viterbi) and neural network inner loops for `nori-lyrics`.
//!
//! Kept in a small leaf crate so dev and test builds optimize only these hot
//! numerical kernels while compiling the rest of `nori-lyrics` unoptimized.

/// Scores are finite or negative infinity. No NaN handling is needed.
#[inline(always)]
pub fn most(a: f32, b: f32) -> f32 {
    if a > b {
        a
    } else {
        b
    }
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

pub fn add<const N: usize>(out: &mut [f32; N], input: &[f32], weights: &[[f32; N]]) {
    add_slice(out, input, weights[..input.len()].as_flattened());
}

pub fn batch<const N: usize, const I: usize>(
    out: &mut [[f32; N]],
    input: &[[f32; I]],
    w: &[[f32; N]],
) {
    const {
        assert!(N.is_multiple_of(8));
    }
    batch_slice(
        out.as_flattened_mut(),
        N,
        input.as_flattened(),
        I,
        w[..I].as_flattened(),
    );
}

#[inline(always)]
fn add_fixed<const N: usize>(out: &mut [f32; N], input: &[f32], weights: &[[f32; N]]) {
    for (&x, row) in input.iter().zip(weights) {
        for j in 0..N {
            out[j] = accumulate(x, row[j], out[j]);
        }
    }
}

/// Matrix-vector multiply-accumulate: `out[j] += sum_i input[i] * weights[i * n + j]`.
fn add_slice(out: &mut [f32], input: &[f32], weights: &[f32]) {
    let n = out.len();
    debug_assert_eq!(weights.len(), input.len() * n);
    macro_rules! specialized {
        ($k:expr) => {{
            let out: &mut [f32; $k] = out.try_into().unwrap();
            let (rows, _) = weights.as_chunks::<$k>();
            add_fixed(out, input, rows);
        }};
    }
    match n {
        2 => specialized!(2),
        5 => specialized!(5),
        6 => specialized!(6),
        7 => specialized!(7),
        8 => specialized!(8),
        16 => specialized!(16),
        32 => specialized!(32),
        40 => specialized!(40),
        64 => specialized!(64),
        72 => specialized!(72),
        75 => specialized!(75),
        80 => specialized!(80),
        96 => specialized!(96),
        _ => {
            for (&x, row) in input.iter().zip(weights.chunks_exact(n)) {
                for (o, &w) in out.iter_mut().zip(row) {
                    *o = accumulate(x, w, *o);
                }
            }
        }
    }
}

// Eight consecutive inputs share each weight load. Process eight outputs
// at a time so the compiler can keep the partial sums in vector registers.
fn batch_fixed<const N: usize, const I: usize>(
    out: &mut [[f32; N]],
    input: &[[f32; I]],
    w: &[[f32; N]],
) {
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
        add_fixed(v, u, w);
    }
}

/// Keep both dimensions constant in the tiled inner loop. The fallback handles
/// new model shapes and the short inputs used in the convolution tests.
fn batch_slice(out: &mut [f32], n: usize, input: &[f32], i_dim: usize, weights: &[f32]) {
    macro_rules! kernels {
        ($(($i:literal, $o:literal)),*) => {
            match (i_dim, n) {
                $(($i, $o) => batch_fixed(
                    out.as_chunks_mut::<$o>().0,
                    input.as_chunks::<$i>().0,
                    weights.as_chunks::<$o>().0,
                ),)*
                _ => {
                    for (dst, src) in out.chunks_exact_mut(n).zip(input.chunks_exact(i_dim)) {
                        add_slice(dst, src, weights);
                    }
                }
            }
        };
    }
    kernels!(
        (16, 16),
        (41, 16),
        (40, 40),
        (91, 40),
        (64, 64),
        (72, 80),
        (80, 80),
        (80, 72)
    );
}

/// Vectorize SiLU by approximating exp(-x) with a power of two times a polynomial.
pub fn silu(x: &mut [f32]) {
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

/// L2-normalize each 16-element head in place.
pub fn normalize(x: &mut [f32]) {
    for head in x.as_chunks_mut::<16>().0 {
        let inv = 1. / head.iter().map(|v| v * v).sum::<f32>().sqrt().max(1.0e-12);
        for v in head {
            *v *= inv;
        }
    }
}

/// How a letter was reached: from the silence before it, or straight from the letter before it. Else it goes on.
pub const WAITED: u8 = 1;
pub const FOLLOWED: u8 = 2;
/// The silence before a letter began with this frame.
pub const FELL: u8 = 4;

/// Scores for one frame and the portion of the lyric reachable in it.
pub struct Frame<'a> {
    pub row: &'a [f32; 32],
    pub blank: f32,
    pub help: f32,
    pub passed: f32,
    pub codes: &'a [u8],
    pub wait: &'a [f32],
    pub last: &'a [f32],
    pub on: &'a [f32],
    pub starts: &'a [f32],
    pub again: &'a [f32],
    pub passes: &'a [f32],
}

pub fn viterbi_step(
    frame: Frame<'_>,
    silent: &mut [f32],
    made: &mut [f32],
    back: Option<&mut [u8]>,
) {
    let Frame {
        row,
        blank,
        help,
        passed,
        codes,
        wait,
        last,
        on,
        starts,
        again,
        passes,
    } = frame;
    let n = codes.len();
    for k in 0..n {
        silent[k] = most(wait[k], last[k]) + blank + passes[k] * passed;
        // A syllable only starts once.
        made[k] = row[usize::from(codes[k]) % 32]
            + most(on[k], most(wait[k], last[k] + again[k]) + starts[k] * help);
    }
    if let Some(to) = back {
        for k in 0..n {
            let follows = last[k] + again[k];
            let enters = most(wait[k], follows) + starts[k] * help > on[k];
            let how = if wait[k] >= follows { WAITED } else { FOLLOWED };
            to[k] = if enters { how } else { 0 } | if last[k] > wait[k] { FELL } else { 0 };
        }
    }
}
