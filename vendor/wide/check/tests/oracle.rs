use candidate as c;
use oracle as o;

macro_rules! compare {
    ($lib:ident, $expr:expr) => {{
        let expected = {
            use oracle as $lib;
            $expr
        };
        let actual = {
            use candidate as $lib;
            $expr
        };
        assert_eq!(actual, expected, "{}", stringify!($expr));
    }};
}
fn floats(a: [f32; 8], b: [f32; 8], d: [f32; 8]) {
    compare!(w, {
        use w::{bytemuck::cast, f32x8 as V, i32x8};
        let (x, y, z) = (V::from(a), V::from_array(b), V::from(d));
        let mut sum = V::ZERO;
        sum += x * y;
        let r = x.trunc();
        let mask = ((x - r).simd_ge(V::HALF) & V::ONE) + r;
        let near = (x - mask * y).abs().simd_le(z) & mask.simd_ge(V::ONE);
        let gain = ((x.abs() + V::splat(1e-10)).ln() * V::splat(-0.35)).exp();
        let n = ((-x).fast_max(V::splat(-87.)).fast_min(V::splat(87.)) * V::LOG2_E).round_ties_even();
        let power: V = cast((n.fast_trunc_int() + i32x8::splat(127)) << 23);
        let bits = [
            x + y,
            x - y,
            x * y,
            x / y,
            x - 16.,
            x / 127.,
            -x,
            x.abs(),
            x.fast_min(y),
            x.fast_max(y),
            x.max(y),
            x.mul_add(y, z),
            x.mul_neg_add(y, z),
            sum,
            r,
            mask,
            near,
            x.round_ties_even(),
            x.ln(),
            x.exp(),
            gain,
            power,
            V::NEG_INFINITY,
        ]
        .map(|v| v.to_array().map(f32::to_bits));
        (
            bits,
            x.reduce_add().to_bits(),
            x.reduce_max().to_bits(),
            near.to_bitmask(),
            x.round_int().to_array(),
            *x.fast_trunc_int().as_array(),
            w::i16x8::from_i32x8_saturate(x.round_int()).to_array(),
        )
    });
    compare!(w, {
        use w::f32x4 as V;
        let [x, y, z] = [a, b, d].map(|v| V::from_array(v[..4].try_into().unwrap()));
        [x * y, x.abs().fast_min(V::splat(6.)), x.fast_max(V::ZERO), x.mul_add(y, z), x.mul_neg_add(y, z)]
            .map(|v| v.to_array().map(f32::to_bits))
    });
}
fn ints(a: [i16; 8], b: [i16; 8]) {
    compare!(w, {
        use w::{i16x8, i32x4, i32x8};
        let x = i16x8::from_array(a);
        let y = i16x8::from_array(b);
        let p = i32x4::ZERO + x.dot(y);
        let q = i32x8::ZERO + x.widening_mul(y);
        (p.to_array(), q.to_array(), (p + p).reduce_add(), (q + q).reduce_add())
    });
}
fn rng() -> impl FnMut() -> u32 {
    let mut state = 0x5a17u32;
    move || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        state
    }
}
#[test]
fn audio_and_quantization() {
    let mut next = rng();
    for i in 0..8192 {
        let scale = [0.000001, 0.5, 1., 4.97, 87., 127., 32768., 1e12][i % 8];
        let mut block = || std::array::from_fn(|_| (next() as i32 as f32 / 2147483648.) * scale);
        floats(block(), block(), block());
        let mut samples = || std::array::from_fn(|_| next() as i16);
        ints(samples(), samples());
    }
}
#[test]
fn boundaries() {
    let cases = [
        [0., -0., 0.5, -0.5, 1.5, -1.5, 2.5, -2.5],
        [f32::from_bits(1), -f32::from_bits(1), f32::MIN_POSITIVE, f32::from_bits(0x7fffff), -1., 1., -0., 0.],
        [88.723, 88.722, 88., -103.63, -103.64, -90., -87., 87.],
        [f32::MAX, f32::MIN, 2147483648., -2147483648., 32768., -32769., 32767.5, -32768.5],
        [f32::INFINITY, f32::NEG_INFINITY, f32::NAN, f32::from_bits(0xffc01234), 0., -0., 1., -1.],
        [-0.; 8],
    ];
    for a in cases {
        floats(a, [1.; 8], [-1.; 8]);
        floats(a, [-0.; 8], [0.; 8]);
    }
    ints([i16::MIN; 8], [i16::MIN; 8]);
    ints([i16::MAX; 8], [i16::MIN; 8]);
}
#[test]
fn pixels() {
    let mut next = rng();
    for _ in 0..2048 {
        let mut row = || std::array::from_fn::<_, 8, _>(|_| (next() >> 24) as f32);
        let (a, b, d) = (row(), row(), row());
        compare!(w, {
            use w::f32x8 as V;
            let y = (V::from(a) - 16.) * V::splat(255. / 219.);
            let u = V::from(b) - 128.;
            let v = V::from(d) - 128.;
            let k = 255. / 224.;
            [
                v.mul_add(V::splat(k * 1.402), y),
                v.mul_add(V::splat(-k * 1.402 * 0.299 / 0.587), u.mul_add(V::splat(-k * 1.772 * 0.114 / 0.587), y)),
                u.mul_add(V::splat(k * 1.772), y),
            ]
            .map(|p| *p.fast_min(V::splat(255.)).fast_max(V::ZERO).fast_trunc_int().as_array())
        });
    }
}
#[test]
fn layout() {
    macro_rules! layout {
        ($t:ident) => {
            assert_eq!(std::alloc::Layout::new::<c::$t>(), std::alloc::Layout::new::<o::$t>())
        };
    }
    layout!(f32x4);
    layout!(f32x8);
    layout!(i32x4);
    layout!(i32x8);
    layout!(i16x8);
}

#[test]
fn raw_binary32_inputs() {
    let mut next = rng();
    for _ in 0..131072 {
        let v = std::array::from_fn(|_| f32::from_bits(next()));
        compare!(w, {
            let a = w::f32x8::from_array(v);
            (
                a.ln().to_array().map(f32::to_bits),
                a.exp().to_array().map(f32::to_bits),
                a.round_int().to_array(),
                a.trunc().to_array().map(f32::to_bits),
                a.to_bitmask(),
            )
        });
    }
}

#[test]
#[allow(deprecated)]
fn terminal_cover_palette() {
    let mut next = rng();
    for _ in 0..8192 {
        let x = std::array::from_fn(|_| (next() as i32 as f32) / 2147483648.);
        let y = std::array::from_fn(|_| (next() as i32 as f32) / 2147483648.);
        let ids = std::array::from_fn(|_| next());
        let bytes = std::array::from_fn(|_| (next() >> 24) as u8);
        compare!(w, {
            use w::{bytemuck::cast, f32x8 as F, i32x8 as I, u8x32, u32x8 as U};
            let a = F::new(x);
            let b = F::new(y);
            let mut k = U::new(ids);
            let j = ((k & U::splat(0x7fff_ffff)) | U::ONE).min(U::splat(63));
            k.as_mut_array()[3] /= 3;
            k += U::ONE;
            let good = a.simd_eq(0.0) | (a.simd_ge(f32::MIN_POSITIVE) & a.simd_le(1.0));
            let (lo, hi) = (a * 0.75, 0.75 * b);
            let mask: U = cast(lo.simd_le(hi));
            let index = mask.blend(j * U::splat(65537) + k, U::ZERO);
            let v = good.blend(lo, hi);
            let bin = ((v - 0.125) * 127.).trunc_int().max(I::ZERO);
            let bytes = u8x32::new(bytes);
            (
                *index.as_array(),
                v.to_array().map(f32::to_bits),
                bin.to_array(),
                good.all(),
                bytes.simd_eq(u8x32::splat(bytes.as_array()[5])).to_bitmask(),
            )
        });
    }
}
