#[expect(deprecated)]
pub use crate::simd::{
    AlignTo, CmpEq, CmpGe, CmpGt, CmpLe, CmpLt, CmpNe, Select, ShuffleExt, f32x4, f32x8, f32x16,
    f64x2, f64x4, f64x8, i8x16, i8x32, i8x64, i16x8, i16x16, i16x32, i32x4, i32x8, i32x16, i64x2,
    i64x4, i64x8, u8x16, u8x32, u8x64, u16x8, u16x16, u16x32, u32x4, u32x8, u32x16, u64x2, u64x4,
    u64x8,
};

// This module is intentionally defined first. `#[macro_use]` only exposes the
// module's macros to code defined after that module. This module contains
// macros that are used by all other modules.
#[macro_use]
mod utils;

// The following modules are intentionally separated by blank lines. These
// modules contain public `impl` blocks for SIMD types. The order of module
// definition controls the order in which `impl` blocks are shown by rustdoc.
// The blank lines prevent rustfmt from reordering these modules.

mod simd;

mod simd_float;

mod simd_integer;

mod simd_signed;

mod simd_unsigned;

mod simd_inconsistent;

// The following modules define each SIMD type's internal representation and
// function implementations. They do not contribute to the public API. For
// functions supported by only some SIMD types, declare the public functions in
// `simd_inconsistent.rs` and have them call internal backend functions defined
// in these modules.

mod f32x16_backend;
mod f32x4_backend;
mod f32x8_backend;
mod f64x2_backend;
mod f64x4_backend;
mod f64x8_backend;
mod i16x16_backend;
mod i16x32_backend;
mod i16x8_backend;
mod i32x16_backend;
mod i32x4_backend;
mod i32x8_backend;
mod i64x2_backend;
mod i64x4_backend;
mod i64x8_backend;
mod i8x16_backend;
mod i8x32_backend;
mod i8x64_backend;
mod u16x16_backend;
mod u16x32_backend;
mod u16x8_backend;
mod u32x16_backend;
mod u32x4_backend;
mod u32x8_backend;
mod u64x2_backend;
mod u64x4_backend;
mod u64x8_backend;
mod u8x16_backend;
mod u8x32_backend;
mod u8x64_backend;

#[allow(unused_imports, reason = "The selected target determines which vector helpers are used.")]
mod backend_imports {
    //! Exports items that should be imported by all SIMD-type backend modules.

    #[cfg(all(target_feature = "neon", target_arch = "aarch64"))]
    pub use core::arch::aarch64::*;
    #[cfg(target_feature = "simd128")]
    pub use core::arch::wasm32::*;
    #[cfg(target_arch = "x86")]
    pub use core::arch::x86::*;
    #[cfg(target_arch = "x86_64")]
    pub use core::arch::x86_64::*;

    pub use bytemuck::{Zeroable, cast, cast_mut};

    #[allow(
        unused_imports,
        reason = "this is only used on some target configurations"
    )]
    pub use crate::utils::software_sqrt;
    pub use crate::{
        ShuffleExt, f32x4, f32x8, f32x16, f64x2, f64x4, f64x8, i8x16, i8x32, i8x64, i16x8, i16x16,
        i16x32, i32x4, i32x8, i32x16, i64x2, i64x4, i64x8, u8x16, u8x32, u8x64, u16x8, u16x16,
        u16x32, u32x4, u32x8, u32x16, u64x2, u64x4, u64x8,
        utils::{
            add_mul_hi_lane_u32, add_mul_hi_lane_u64, add_mul_lo_lane_u32, add_mul_lo_lane_u64,
            add_mul_operand_mask_u32, add_mul_operand_mask_u64, generic_bit_blend,
        },
    };
}
