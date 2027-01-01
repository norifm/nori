//! NEON translations of wide 1.8.0 src/f32x8_backend.rs (ln_backend,
//! exp_backend) and src/utils.rs (polynomial_5, polynomial_8). Keep the
//! split ln(2), grouping, fused operations and exceptional bit patterns.

use super::{cast, f32x8};
use core::arch::aarch64::*;

const HI: f32 = 0.693359375;
const LO: f32 = -2.12194440e-4;
const NAN: f32 = f32::from_bits(0x7fc00101);

impl f32x8 {
    #[inline(always)]
    pub fn ln(self) -> Self {
        let [a, b] = cast(self);
        cast([ln(a), ln(b)])
    }
    #[inline(always)]
    pub fn exp(self) -> Self {
        let [a, b] = cast(self);
        cast([exp(a), exp(b)])
    }
}

#[inline(always)]
fn ln(v: float32x4_t) -> float32x4_t {
    // SAFETY: this module only builds for NEON. All inputs are registers.
    unsafe {
        let bits = vreinterpretq_u32_f32(v);
        let frac =
            vreinterpretq_f32_u32(vorrq_u32(vandq_u32(bits, vdupq_n_u32(0x007fffff)), vdupq_n_u32(0x3f000000)));
        let exponent = vsubq_f32(vcvtq_f32_u32(vshrq_n_u32::<23>(bits)), vdupq_n_f32(127.));
        let high = vcgtq_f32(frac, vdupq_n_f32(core::f32::consts::FRAC_1_SQRT_2));
        let one = vdupq_n_f32(1.);
        let x = vsubq_f32(vbslq_f32(high, frac, vaddq_f32(frac, frac)), one);
        let e = vbslq_f32(high, vaddq_f32(exponent, one), exponent);
        let x2 = vmulq_f32(x, x);
        let x4 = vmulq_f32(x2, x2);
        let p01 = vfmaq_n_f32(vdupq_n_f32(3.3333331174e-1), x, -2.4999993993e-1);
        let p23 = vfmaq_n_f32(vdupq_n_f32(2.0000714765e-1), x, -1.6668057665e-1);
        let p45 = vfmaq_n_f32(vdupq_n_f32(1.4249322787e-1), x, -1.2420140846e-1);
        let p67 = vfmaq_n_f32(vdupq_n_f32(1.1676998740e-1), x, -1.1514610310e-1);
        let low = vfmaq_f32(p01, x2, p23);
        let high = vfmaq_f32(p45, x2, p67);
        let p = vfmaq_f32(vfmaq_n_f32(low, vmulq_f32(x4, x4), 7.0376836292e-2), x4, high);
        let p = vfmaq_n_f32(vmulq_f32(vmulq_f32(x2, x), p), e, LO);
        let result = vfmaq_n_f32(vaddq_f32(p, vfmsq_n_f32(x, x2, 0.5)), e, HI);
        let pos = vbslq_f32(vcltq_f32(v, vdupq_n_f32(f32::INFINITY)), result, v);
        let signed = vbslq_f32(vcltzq_s32(vreinterpretq_s32_f32(v)), vdupq_n_f32(NAN), pos);
        vbslq_f32(vcltq_f32(vabsq_f32(v), vdupq_n_f32(f32::MIN_POSITIVE)), vdupq_n_f32(f32::NEG_INFINITY), signed)
    }
}

#[inline(always)]
fn exp(v: float32x4_t) -> float32x4_t {
    // SAFETY: NEON only. Vector shifts also define the out-of-range lanes.
    unsafe {
        let r = vrndnq_f32(vmulq_n_f32(v, core::f32::consts::LOG2_E));
        let x = vfmsq_n_f32(vfmsq_n_f32(v, r, HI), r, LO);
        let x2 = vmulq_f32(x, x);
        let low = vfmaq_n_f32(vdupq_n_f32(0.5), x, 1. / 6.);
        let middle = vfmaq_n_f32(vdupq_n_f32(1. / 24.), x, 1. / 120.);
        let high = vfmaq_n_f32(vdupq_n_f32(1. / 720.), x, 1. / 5040.);
        let p = vfmaq_f32(vfmaq_f32(low, high, vmulq_f32(x2, x2)), middle, x2);
        // Keep 2^128 as 2 * 2^127 and produce subnormals down to 2^-149.
        let n = vcvtq_s32_f32(r);
        let limit = vdupq_n_s32(127);
        let one = vdupq_n_f32(1.);
        let scale = vbslq_f32(vcgtq_s32(n, limit), vdupq_n_f32(2.), one);
        let biased = vaddq_s32(vminq_s32(n, limit), limit);
        let tiny = vshlq_s32(vdupq_n_s32(1), vaddq_s32(n, vdupq_n_s32(149)));
        let power = vreinterpretq_f32_s32(vbslq_s32(vclezq_s32(biased), tiny, vshlq_n_s32::<23>(biased)));
        let value = vmulq_f32(vmulq_f32(vaddq_f32(vfmaq_f32(x, p, x2), one), scale), power);
        let large = vbslq_f32(vcgtq_f32(v, vdupq_n_f32(88.723)), vdupq_n_f32(f32::INFINITY), value);
        let small = vbslq_f32(vcltq_f32(v, vdupq_n_f32(-103.63)), vdupq_n_f32(0.), large);
        vbslq_f32(vceqq_f32(v, v), small, vdupq_n_f32(NAN))
    }
}
