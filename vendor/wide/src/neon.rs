//! Only the vectors Nori and Quantette use on AArch64.
//! Altered implementation based on wide 1.8.0. See NORI.md.
//! The masks, order of operations and special values follow wide 1.8.0.
use bytemuck::cast;
use core::{arch::aarch64::*, ops::*};
mod math;

macro_rules! vector {
    ($name:ident, $t:ty, $n:literal, $align:literal) => {
        #[repr(C, align($align))]
        #[derive(Clone, Copy, Debug)]
        pub struct $name([$t; $n]);
        // SAFETY: all bit patterns are valid. The single field fills its alignment
        // exactly, so no bit cast can read internal or trailing padding.
        unsafe impl bytemuck::Zeroable for $name {}
        unsafe impl bytemuck::Pod for $name {}
        impl $name {
            pub const ZERO: Self = Self::splat(0 as $t);
            #[inline]
            pub const fn splat(x: $t) -> Self {
                Self([x; $n])
            }
            #[inline]
            pub const fn from_array(a: [$t; $n]) -> Self {
                Self(a)
            }
            #[inline]
            pub const fn new(a: [$t; $n]) -> Self {
                Self(a)
            }
            #[inline]
            pub const fn as_array(&self) -> &[$t; $n] {
                &self.0
            }
            #[inline]
            pub fn as_mut_array(&mut self) -> &mut [$t; $n] {
                &mut self.0
            }
            #[inline]
            pub const fn to_array(self) -> [$t; $n] {
                self.0
            }
        }
    };
}
vector!(f32x4, f32, 4, 16);
vector!(f32x8, f32, 8, 32);
vector!(i32x4, i32, 4, 16);
vector!(i32x8, i32, 8, 32);
vector!(i16x8, i16, 8, 16);

// Each eight-lane operation is two independent NEON operations. Keep the two
// halves visible to LLVM even when iterator helpers land in a different CGU.
// SAFETY: the module requires AArch64 NEON. These are register operations only.
macro_rules! both {
    ($v:ident, $op:ident $(,$rhs:ident)*) => {{
        let [a, b] = cast($v);
        unsafe { cast([$op(a, $(cast::<_, [_; 2]>($rhs)[0]),*), $op(b, $(cast::<_, [_; 2]>($rhs)[1]),*)]) }
    }};
}
macro_rules! binary {
    ($v:ident, $trait:ident, $method:ident, $op:ident) => {
        impl $trait for $v {
            type Output = Self;
            #[inline(always)]
            fn $method(self, rhs: Self) -> Self {
                both!(self, $op, rhs)
            }
        }
    };
}
binary!(i32x8, Add, add, vaddq_s32);
binary!(f32x8, Mul, mul, vmulq_f32);
binary!(f32x8, Div, div, vdivq_f32);
binary!(f32x8, Add, add, vaddq_f32);
binary!(f32x8, Sub, sub, vsubq_f32);

impl i16x8 {
    #[inline(always)]
    pub fn from_i32x8_saturate(a: i32x8) -> Self {
        let [lo, hi] = cast(a);
        unsafe { cast(vqmovn_high_s32(vqmovn_s32(lo), hi)) }
    }
    #[inline(always)]
    pub fn widening_mul(self, b: Self) -> i32x8 {
        let (a, b) = (cast(self), cast(b));
        unsafe { cast([vmull_s16(vget_low_s16(a), vget_low_s16(b)), vmull_high_s16(a, b)]) }
    }
    #[inline(always)]
    pub fn dot(self, b: Self) -> i32x4 {
        let [lo, hi] = cast(self.widening_mul(b));
        unsafe { cast(vpaddq_s32(lo, hi)) }
    }
}
impl Add for i32x4 {
    type Output = Self;
    #[inline(always)]
    fn add(self, b: Self) -> Self {
        unsafe { cast(vaddq_s32(cast(self), cast(b))) }
    }
}
impl i32x4 {
    #[inline(always)]
    pub fn reduce_add(self) -> i32 {
        unsafe { vaddvq_s32(cast(self)) }
    }
}
impl i32x8 {
    #[inline]
    pub fn max(self, b: Self) -> Self {
        both!(self, vmaxq_s32, b)
    }
    #[inline(always)]
    pub fn reduce_add(self) -> i32 {
        let [lo, hi] = cast(self);
        unsafe { vaddvq_s32(vaddq_s32(lo, hi)) }
    }
}
impl Shl<i32> for i32x8 {
    type Output = Self;
    #[inline(always)]
    fn shl(self, n: i32) -> Self {
        let shifts = Self::splat(n & 31);
        both!(self, vshlq_s32, shifts)
    }
}
impl Mul for f32x4 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, b: Self) -> Self {
        unsafe { cast(vmulq_f32(cast(self), cast(b))) }
    }
}
impl f32x4 {
    #[inline(always)]
    pub fn abs(self) -> Self {
        unsafe { cast(vabsq_f32(cast(self))) }
    }
    #[inline(always)]
    pub fn mul_add(self, a: Self, b: Self) -> Self {
        unsafe { cast(vfmaq_f32(cast(b), cast(self), cast(a))) }
    }
    #[inline(always)]
    pub fn mul_neg_add(self, a: Self, b: Self) -> Self {
        unsafe { cast(vfmsq_f32(cast(b), cast(self), cast(a))) }
    }
    #[inline(always)]
    pub fn fast_max(self, b: Self) -> Self {
        unsafe { cast(vmaxq_f32(cast(self), cast(b))) }
    }
    #[inline(always)]
    pub fn fast_min(self, b: Self) -> Self {
        unsafe { cast(vminq_f32(cast(self), cast(b))) }
    }
}
impl From<[f32; 8]> for f32x8 {
    #[inline]
    fn from(a: [f32; 8]) -> Self {
        Self(a)
    }
}
impl Sub<f32> for f32x8 {
    type Output = Self;
    #[inline]
    fn sub(self, b: f32) -> Self {
        self - Self::splat(b)
    }
}
impl Div<f32> for f32x8 {
    type Output = Self;
    #[inline]
    fn div(self, b: f32) -> Self {
        self / Self::splat(b)
    }
}
impl AddAssign for f32x8 {
    #[inline]
    fn add_assign(&mut self, b: Self) {
        *self = *self + b
    }
}
impl Neg for f32x8 {
    type Output = Self;
    #[inline]
    fn neg(self) -> Self {
        both!(self, vnegq_f32)
    }
}
impl BitAnd for f32x8 {
    type Output = Self;
    #[inline]
    fn bitand(self, b: Self) -> Self {
        both!(self, vandq_u32, b)
    }
}
impl f32x8 {
    pub const ONE: Self = Self::splat(1.);
    pub const HALF: Self = Self::splat(0.5);
    pub const LOG2_E: Self = Self::splat(core::f32::consts::LOG2_E);
    pub const NEG_INFINITY: Self = Self::splat(f32::NEG_INFINITY);
    #[inline(always)]
    pub fn abs(self) -> Self {
        both!(self, vabsq_f32)
    }
    #[inline(always)]
    pub fn mul_add(self, a: Self, b: Self) -> Self {
        both!(b, vfmaq_f32, self, a)
    }
    #[inline(always)]
    pub fn mul_neg_add(self, a: Self, b: Self) -> Self {
        both!(b, vfmsq_f32, self, a)
    }
    #[inline(always)]
    pub fn fast_max(self, b: Self) -> Self {
        both!(self, vmaxq_f32, b)
    }
    #[inline(always)]
    pub fn fast_min(self, b: Self) -> Self {
        both!(self, vminq_f32, b)
    }
    #[inline(always)]
    pub fn max(self, b: Self) -> Self {
        both!(self, vmaxnmq_f32, b)
    }
    #[inline(always)]
    pub fn reduce_max(self) -> f32 {
        let [lo, hi] = cast(self);
        unsafe { vmaxnmvq_f32(vmaxnmq_f32(lo, hi)) }
    }
    #[inline(always)]
    pub fn reduce_add(self) -> f32 {
        // Preserve the two left folds used for four-lane vectors.
        self.0[..4].iter().sum::<f32>() + self.0[4..].iter().sum::<f32>()
    }
    #[inline]
    pub fn trunc(self) -> Self {
        both!(self, vrndq_f32)
    }
    #[inline]
    pub fn round_ties_even(self) -> Self {
        both!(self, vrndnq_f32)
    }
    #[inline]
    pub fn round_int(self) -> i32x8 {
        both!(self, vcvtnq_s32_f32)
    }
    #[inline]
    pub fn fast_trunc_int(self) -> i32x8 {
        both!(self, vcvtq_s32_f32)
    }
    #[inline]
    pub fn simd_ge(self, b: impl Into<Self>) -> Self {
        let b = b.into();
        both!(self, vcgeq_f32, b)
    }
    #[inline]
    pub fn simd_le(self, b: impl Into<Self>) -> Self {
        b.into().simd_ge(self)
    }
    #[inline]
    pub fn to_bitmask(self) -> u32 {
        self.0.into_iter().enumerate().fold(0, |mask, (i, x)| mask | ((x.to_bits() >> 31) << i))
    }
}

// The Sixel palette in the terminal uses Quantette for color conversion,
// histogram bins and the nearest palette entry.
vector!(u32x8, u32, 8, 32);
vector!(u8x32, u8, 32, 32);
binary!(u32x8, Add, add, vaddq_u32);
binary!(u32x8, Mul, mul, vmulq_u32);
binary!(u32x8, BitAnd, bitand, vandq_u32);
binary!(u32x8, BitOr, bitor, vorrq_u32);
binary!(f32x8, BitOr, bitor, vorrq_u32);

impl AddAssign for u32x8 {
    #[inline]
    fn add_assign(&mut self, b: Self) {
        *self = *self + b
    }
}

impl u32x8 {
    pub const ONE: Self = Self::splat(1);
    #[inline]
    pub fn min(self, b: Self) -> Self {
        both!(self, vminq_u32, b)
    }
    #[inline]
    pub fn blend(self, yes: Self, no: Self) -> Self {
        both!(self, vbslq_u32, yes, no)
    }
}
impl From<f32> for f32x8 {
    #[inline]
    fn from(x: f32) -> Self {
        Self::splat(x)
    }
}
impl Mul<f32x8> for f32 {
    type Output = f32x8;
    #[inline]
    fn mul(self, b: f32x8) -> f32x8 {
        f32x8::splat(self) * b
    }
}
impl Mul<f32> for f32x8 {
    type Output = Self;
    #[inline]
    fn mul(self, b: f32) -> Self {
        self * Self::splat(b)
    }
}
impl f32x8 {
    #[inline]
    pub fn simd_eq(self, b: impl Into<Self>) -> Self {
        let b = b.into();
        both!(self, vceqq_f32, b)
    }
    #[inline]
    pub fn blend(self, yes: Self, no: Self) -> Self {
        both!(self, vbslq_f32, yes, no)
    }
    #[inline]
    pub fn all(self) -> bool {
        self.to_bitmask() == 0xff
    }
    #[inline]
    pub fn trunc_int(self) -> i32x8 {
        self.fast_trunc_int()
    }
}
impl u8x32 {
    #[inline]
    pub fn simd_eq(self, b: Self) -> Self {
        both!(self, vceqq_u8, b)
    }
    #[inline]
    pub fn to_bitmask(self) -> u32 {
        self.0.into_iter().enumerate().fold(0, |mask, (i, x)| mask | (u32::from(x >> 7) << i))
    }
}
// Quantette also imports the old comparison traits.
macro_rules! comparison {
    ($name:ident, $op:ident, $($t:ty),+) => {
        pub trait $name<Rhs = Self> {
            type Output;
            fn $op(self, other:Rhs) -> Self::Output;
        }
        $(impl $name for $t {
            type Output=Self;
            #[inline]
            fn $op(self, other: Self) -> Self { self.$op(other) }
        })+
    };
}
comparison!(CmpEq, simd_eq, f32x8, u8x32);
comparison!(CmpGe, simd_ge, f32x8);
comparison!(CmpLe, simd_le, f32x8);
