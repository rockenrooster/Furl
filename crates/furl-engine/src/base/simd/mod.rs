//! The instructions that the kernels are made of. They were written for x86-64 with AVX2 and call its instructions by the names that these have there. For
//! other processors the same names stand here and do the same to the last bit, so that every kernel exists once, and all make the same archives.
//!
//! `lanes` says of those with 16 bytes what they do, number by number, for any processor. `neon` has them in the instructions of ARM64, `sse` in those of x86-64 without AVX2.
//! Those with 32 bytes are nearly all two of 16 bytes side by side: `wide`. With the feature `portable` x86-64 takes them from `lanes`, so that all tests can be run with
//! that; `tests` compares each one with that of the processor, and `neon` with `lanes`.
//!
//! Only what the kernels use is there. Whoever needs another one adds it to `lanes`, to `neon` if that is quicker, to `sse`, to `wide`, and to `tests`.
#[cfg(all(target_arch = "x86_64", target_feature = "avx2", not(feature = "portable")))]
pub use core::arch::x86_64::*;

#[cfg(not(all(target_arch = "x86_64", target_feature = "avx2", not(feature = "portable"))))]
pub use own::*;

#[cfg(any(not(all(target_arch = "x86_64", target_feature = "avx2", not(feature = "portable"))), test))]
#[allow(non_camel_case_types, dead_code, clippy::too_many_arguments)]
mod own {
    mod lanes;
    #[cfg(target_arch = "aarch64")]
    mod neon;
    #[cfg(all(target_arch = "x86_64", not(target_feature = "avx2")))]
    mod sse;
    #[cfg(test)]
    mod tests;
    mod wide;

    #[cfg(all(target_arch = "x86_64", any(target_feature = "avx2", feature = "portable")))]
    pub use lanes::*;
    #[cfg(target_arch = "aarch64")]
    pub use neon::*;
    #[cfg(all(target_arch = "x86_64", not(any(target_feature = "avx2", feature = "portable"))))]
    pub use sse::*;
    pub use wide::*;

    #[cfg(target_arch = "x86_64")]
    pub use core::arch::x86_64::{__m128, __m128d, __m128i};
    #[derive(Clone, Copy, Debug)]
    #[repr(C, align(32))]
    pub struct __m256i([__m128i; 2]);
    #[derive(Clone, Copy, Debug)]
    #[repr(C, align(32))]
    pub struct __m256([__m128; 2]);
    #[derive(Clone, Copy, Debug)]
    #[repr(C, align(32))]
    pub struct __m256d([__m128d; 2]);

    pub const _MM_HINT_T0: i32 = 3;
    pub const _MM_HINT_T1: i32 = 2;
    pub const _MM_HINT_ET0: i32 = 7;
    pub const _CMP_GT_OQ: i32 = 30;

    /// The same bytes, seen as something else that has as many.
    #[inline(always)]
    unsafe fn seen<T: Copy, U: Copy>(x: T) -> U {
        const { assert!(size_of::<T>() == size_of::<U>()) };
        core::mem::transmute_copy(&x)
    }
}
