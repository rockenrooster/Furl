//! The same as `lanes`, in the instructions of ARM64. `tests` compares the two.
use core::arch::aarch64::*;

use super::*;

#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct __m128i(uint8x16_t);
#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct __m128(float32x4_t);
#[derive(Clone, Copy, Debug)]
#[repr(C, align(16))]
pub struct __m128d(float64x2_t);

/// From `lanes`, where the compiler finds the right instructions by itself or it does not matter.
pub use super::lanes::{
    _addcarry_u64, _blsr_u64, _bzhi_u32, _bzhi_u64, _mm_add_ss, _mm_and_pd, _mm_and_ps, _mm_andnot_ps, _mm_blend_epi16,
    _mm_blend_pd, _mm_blend_ps, _mm_castpd_si128, _mm_castsi128_pd, _mm_castsi128_ps, _mm_cvtsd_si32,
    _mm_cvtsi32_si128, _mm_cvtsi64_si128, _mm_cvtsi128_si32, _mm_cvtsi128_si64, _mm_cvtss_f32, _mm_cvtss_si32,
    _mm_div_ss, _mm_extract_epi64, _mm_hadd_pd, _mm_insert_epi8, _mm_insert_epi16, _mm_insert_epi32, _mm_load_si128,
    _mm_loadh_pd, _mm_loadl_epi64, _mm_loadu_ps, _mm_max_ss, _mm_min_ss, _mm_movehl_ps, _mm_movemask_pd,
    _mm_movemask_ps, _mm_or_pd, _mm_pause, _mm_set_epi64x, _mm_set_sd, _mm_set_ss, _mm_setr_epi8, _mm_setr_epi16,
    _mm_setr_epi32, _mm_setr_ps, _mm_setzero_ps, _mm_setzero_si128, _mm_sfence, _mm_shuffle_epi32, _mm_shuffle_pd,
    _mm_shuffle_ps, _mm_store_si128, _mm_storeh_pd, _mm_storel_epi64, _mm_stream_si128, _mm_unpackhi_pd,
    _mm_unpacklo_pd, _mm_xor_ps, _pext_u32, _tzcnt_u32, _tzcnt_u64,
};

macro_rules! of_two {
    ($($name:ident $v:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $v, b: $v) -> $v {
            seen($f(seen(a), seen(b)))
        }
    )*};
}
of_two! {
    _mm_add_epi8 __m128i: vaddq_u8;
    _mm_add_epi16 __m128i: vaddq_u16;
    _mm_add_epi32 __m128i: vaddq_u32;
    _mm_add_epi64 __m128i: vaddq_u64;
    _mm_sub_epi8 __m128i: vsubq_u8;
    _mm_sub_epi16 __m128i: vsubq_u16;
    _mm_sub_epi32 __m128i: vsubq_u32;
    _mm_adds_epi8 __m128i: vqaddq_s8;
    _mm_adds_epi16 __m128i: vqaddq_s16;
    _mm_adds_epu8 __m128i: vqaddq_u8;
    _mm_adds_epu16 __m128i: vqaddq_u16;
    _mm_subs_epi16 __m128i: vqsubq_s16;
    _mm_subs_epu8 __m128i: vqsubq_u8;
    _mm_and_si128 __m128i: vandq_u8;
    _mm_or_si128 __m128i: vorrq_u8;
    _mm_xor_si128 __m128i: veorq_u8;
    _mm_andnot_si128 __m128i: |a, b| vbicq_u8(b, a);
    _mm_cmpeq_epi8 __m128i: vceqq_u8;
    _mm_cmpeq_epi16 __m128i: vceqq_u16;
    _mm_cmpeq_epi32 __m128i: vceqq_u32;
    _mm_cmpgt_epi8 __m128i: vcgtq_s8;
    _mm_cmpgt_epi16 __m128i: vcgtq_s16;
    _mm_cmpgt_epi32 __m128i: vcgtq_s32;
    _mm_cmpgt_epi64 __m128i: vcgtq_s64;
    _mm_min_epu8 __m128i: vminq_u8;
    _mm_max_epu8 __m128i: vmaxq_u8;
    _mm_min_epu16 __m128i: vminq_u16;
    _mm_max_epu16 __m128i: vmaxq_u16;
    _mm_max_epi16 __m128i: vmaxq_s16;
    _mm_min_epu32 __m128i: vminq_u32;
    _mm_max_epu32 __m128i: vmaxq_u32;
    _mm_max_epi32 __m128i: vmaxq_s32;
    _mm_mullo_epi16 __m128i: vmulq_u16;
    _mm_mullo_epi32 __m128i: vmulq_u32;
    _mm_avg_epu16 __m128i: vrhaddq_u16;
    _mm_unpacklo_epi8 __m128i: vzip1q_u8;
    _mm_unpackhi_epi8 __m128i: vzip2q_u8;
    _mm_unpacklo_epi16 __m128i: vzip1q_u16;
    _mm_unpackhi_epi16 __m128i: vzip2q_u16;
    _mm_unpacklo_epi32 __m128i: vzip1q_u32;
    _mm_unpackhi_epi32 __m128i: vzip2q_u32;
    _mm_unpacklo_epi64 __m128i: vzip1q_u64;
    _mm_unpackhi_epi64 __m128i: vzip2q_u64;
    _mm_hadd_epi32 __m128i: vpaddq_u32;
    // numbers above 15 give zero, as those with the uppermost bit do there
    _mm_shuffle_epi8 __m128i: |a, b| vqtbl1q_u8(a, vandq_u8(b, vdupq_n_u8(0x8f)));
    _mm_packs_epi16 __m128i: |a, b| vcombine_s8(vqmovn_s16(a), vqmovn_s16(b));
    _mm_packus_epi16 __m128i: |a, b| vcombine_u8(vqmovun_s16(a), vqmovun_s16(b));
    _mm_packs_epi32 __m128i: |a, b| vcombine_s16(vqmovn_s32(a), vqmovn_s32(b));
    _mm_packus_epi32 __m128i: |a, b| vcombine_u16(vqmovun_s32(a), vqmovun_s32(b));
    _mm_mulhi_epu16 __m128i: |a, b| {
        let (low, high) = (vmull_u16(vget_low_u16(a), vget_low_u16(b)), vmull_high_u16(a, b));
        vuzp2q_u16(vreinterpretq_u16_u32(low), vreinterpretq_u16_u32(high))
    };
    _mm_mulhi_epi16 __m128i: |a, b| {
        let (low, high) = (vmull_s16(vget_low_s16(a), vget_low_s16(b)), vmull_high_s16(a, b));
        vuzp2q_s16(vreinterpretq_s16_s32(low), vreinterpretq_s16_s32(high))
    };
    // SQRDMULH does the same in one step, but for -32768 times itself
    _mm_mulhrs_epi16 __m128i: |a, b| {
        let (low, high) = (vmull_s16(vget_low_s16(a), vget_low_s16(b)), vmull_high_s16(a, b));
        vcombine_s16(vrshrn_n_s32::<15>(low), vrshrn_n_s32::<15>(high))
    };
    _mm_madd_epi16 __m128i: |a, b| {
        vpaddq_s32(vmull_s16(vget_low_s16(a), vget_low_s16(b)), vmull_high_s16(a, b))
    };
    _mm_maddubs_epi16 __m128i: |a: uint8x16_t, b: int8x16_t| {
        let low = vmulq_s16(vreinterpretq_s16_u16(vmovl_u8(vget_low_u8(a))), vmovl_s8(vget_low_s8(b)));
        let high = vmulq_s16(vreinterpretq_s16_u16(vmovl_high_u8(a)), vmovl_high_s8(b));
        vqaddq_s16(vuzp1q_s16(low, high), vuzp2q_s16(low, high))
    };
    _mm_mul_epu32 __m128i: |a, b| vmull_u32(vmovn_u64(a), vmovn_u64(b));
    _mm_sad_epu8 __m128i: |a, b| vpaddlq_u32(vpaddlq_u16(vpaddlq_u8(vabdq_u8(a, b))));
    _mm_sign_epi8 __m128i: |a: int8x16_t, b: int8x16_t| {
        let turned = vbslq_s8(vcltzq_s8(b), vnegq_s8(a), a);
        vbicq_s8(turned, vreinterpretq_s8_u8(vceqzq_s8(b)))
    };
    // to the left by a number below zero; what is larger than the lowest byte can say has to be made smaller first
    _mm_srlv_epi32 __m128i: |a: uint32x4_t, b: uint32x4_t| {
        vshlq_u32(a, vnegq_s32(vreinterpretq_s32_u32(vminq_u32(b, vdupq_n_u32(32)))))
    };
    _mm_add_ps __m128: vaddq_f32;
    _mm_sub_ps __m128: vsubq_f32;
    _mm_mul_ps __m128: vmulq_f32;
    // the second one if they are equal, or if one of them is no number
    _mm_min_ps __m128: |a, b| vbslq_f32(vcltq_f32(a, b), a, b);
    _mm_max_ps __m128: |a, b| vbslq_f32(vcgtq_f32(a, b), a, b);
    _mm_add_pd __m128d: vaddq_f64;
    _mm_sub_pd __m128d: vsubq_f64;
    _mm_mul_pd __m128d: vmulq_f64;
    _mm_div_pd __m128d: vdivq_f64;
    _mm_min_pd __m128d: |a, b| vbslq_f64(vcltq_f64(a, b), a, b);
    _mm_max_pd __m128d: |a, b| vbslq_f64(vcgtq_f64(a, b), a, b);
    _mm_cmpgt_pd __m128d: vcgtq_f64;
}

macro_rules! of_one {
    ($($(#[$what:meta])? $name:ident $from:ty => $to:ty: $f:expr;)*) => {$(
        $(#[$what])?
        #[inline(always)]
        pub unsafe fn $name(a: $from) -> $to {
            seen($f(seen(a)))
        }
    )*};
}
of_one! {
    _mm_abs_epi8 __m128i => __m128i: vabsq_s8;
    _mm_abs_epi16 __m128i => __m128i: vabsq_s16;
    _mm_cvtepi8_epi16 __m128i => __m128i: |a| vmovl_s8(vget_low_s8(a));
    _mm_cvtepu8_epi16 __m128i => __m128i: |a| vmovl_u8(vget_low_u8(a));
    _mm_cvtepi16_epi32 __m128i => __m128i: |a| vmovl_s16(vget_low_s16(a));
    _mm_cvtepu16_epi32 __m128i => __m128i: |a| vmovl_u16(vget_low_u16(a));
    second_epi8_epi16 __m128i => __m128i: vmovl_high_s8;
    second_epu8_epi16 __m128i => __m128i: vmovl_high_u8;
    second_epi16_epi32 __m128i => __m128i: vmovl_high_s16;
    second_epu16_epi32 __m128i => __m128i: vmovl_high_u16;
    _mm_cvtepi32_ps __m128i => __m128: vcvtq_f32_s32;
    _mm_cvtps_epi32 __m128 => __m128i: |a: float32x4_t| or_smallest(a, vcvtnq_s32_f32(a));
    _mm_cvttps_epi32 __m128 => __m128i: |a: float32x4_t| or_smallest(a, vcvtq_s32_f32(a));
    _mm_cvtps_pd __m128 => __m128d: |a| vcvt_f64_f32(vget_low_f32(a));
    second_ps_pd __m128 => __m128d: vcvt_high_f64_f32;
}
/// What does not fit, and what is no number, becomes the smallest one there is. Here it would be the largest one, or zero.
#[inline(always)]
unsafe fn or_smallest(a: float32x4_t, whole: int32x4_t) -> int32x4_t {
    vbslq_s32(vcltq_f32(a, vdupq_n_f32(2_147_483_648.0)), whole, vdupq_n_s32(i32::MIN))
}

/// So many bits to the left, or to the right.
const fn to<const SIGN: i32>(n: i32) -> i32 {
    SIGN * n
}
macro_rules! by_number {
    ($($name:ident $register:ident $f:ident $all:ident $most:literal $sign:literal;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name<const N: i32>(a: __m128i) -> __m128i {
            let n = (N as u8 as i32).min($most);
            seen($f(seen(a), $all(to::<$sign>(n) as _)))
        }
        #[inline(always)]
        pub unsafe fn $register(a: __m128i, bits: __m128i) -> __m128i {
            let n = _mm_cvtsi128_si64(bits) as u64;
            seen($f(seen(a), $all(to::<$sign>(n.min($most) as i32) as _)))
        }
    )*};
}
// by a number below zero that is to the right, and by as many bits as there are nothing is left
by_number! {
    _mm_slli_epi16 _mm_sll_epi16 vshlq_u16 vdupq_n_s16 16 1;
    _mm_slli_epi32 _mm_sll_epi32 vshlq_u32 vdupq_n_s32 32 1;
    _mm_slli_epi64 _mm_sll_epi64 vshlq_u64 vdupq_n_s64 64 1;
    _mm_srli_epi16 _mm_srl_epi16 vshlq_u16 vdupq_n_s16 16 -1;
    _mm_srli_epi32 _mm_srl_epi32 vshlq_u32 vdupq_n_s32 32 -1;
    _mm_srli_epi64 _mm_srl_epi64 vshlq_u64 vdupq_n_s64 64 -1;
    _mm_srai_epi16 _mm_sra_epi16 vshlq_s16 vdupq_n_s16 15 -1;
    _mm_srai_epi32 _mm_sra_epi32 vshlq_s32 vdupq_n_s32 31 -1;
}

/// Sixteen of these 32 bytes, by their numbers; zero for larger ones.
#[inline(always)]
pub(super) unsafe fn chosen(low: __m128i, high: __m128i, from: [u8; 16]) -> __m128i {
    seen(vqtbl2q_u8(uint8x16x2_t(seen(low), seen(high)), seen(from)))
}
const fn numbers_from(n: i32) -> [u8; 16] {
    let (mut r, mut i) = ([0xff; 16], 0);
    while i < 16 {
        if n + i >= 0 && n + i < 32 {
            r[i as usize] = (n + i) as u8;
        }
        i += 1;
    }
    r
}
#[inline(always)]
pub unsafe fn _mm_alignr_epi8<const N: i32>(a: __m128i, b: __m128i) -> __m128i {
    chosen(b, a, const { numbers_from(N) })
}
#[inline(always)]
pub unsafe fn _mm_srli_si128<const N: i32>(a: __m128i) -> __m128i {
    chosen(a, _mm_setzero_si128(), const { numbers_from(N) })
}
#[inline(always)]
pub unsafe fn _mm_slli_si128<const N: i32>(a: __m128i) -> __m128i {
    chosen(_mm_setzero_si128(), a, const { numbers_from(if N > 16 { 0 } else { 16 - N }) })
}
#[inline(always)]
pub unsafe fn _mm_blendv_epi8(a: __m128i, b: __m128i, mask: __m128i) -> __m128i {
    seen(vbslq_u8(vcltzq_s8(seen(mask)), seen(b), seen(a)))
}
/// The smallest number, and where it stands first.
#[inline(always)]
pub unsafe fn _mm_minpos_epu16(a: __m128i) -> __m128i {
    let least = vminvq_u16(seen(a));
    let there = vmovn_u16(vceqq_u16(seen(a), vdupq_n_u16(least)));
    let first = vget_lane_u64::<0>(vreinterpret_u64_u8(there)).trailing_zeros() / 8;
    seen(vsetq_lane_u32::<0>(u32::from(least) | first << 16, vdupq_n_u32(0)))
}
/// A bit for each byte, the uppermost one, where it belongs in its half of eight.
#[inline(always)]
unsafe fn uppermost(a: __m128i) -> uint8x16_t {
    const PLACES: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
    vandq_u8(vcltzq_s8(seen(a)), seen(PLACES))
}
#[inline(always)]
pub unsafe fn _mm_movemask_epi8(a: __m128i) -> i32 {
    let a = uppermost(a);
    let a = vpaddq_u8(a, a);
    let a = vpaddq_u8(a, a);
    vgetq_lane_u16::<0>(vreinterpretq_u16_u8(vpaddq_u8(a, a))).into()
}
#[inline(always)]
pub unsafe fn _mm256_movemask_epi8(a: __m256i) -> i32 {
    let a = vpaddq_u8(uppermost(a.0[0]), uppermost(a.0[1]));
    let a = vpaddq_u8(a, a);
    vgetq_lane_s32::<0>(vreinterpretq_s32_u8(vpaddq_u8(a, a)))
}
macro_rules! all_alike {
    ($($name:ident $t:ty => $v:ty: $f:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(x: $t) -> $v {
            seen($f(x))
        }
    )*};
}
all_alike! {
    _mm_set1_epi8 i8 => __m128i: vdupq_n_s8;
    _mm_set1_epi16 i16 => __m128i: vdupq_n_s16;
    _mm_set1_epi32 i32 => __m128i: vdupq_n_s32;
    _mm_set1_epi64x i64 => __m128i: vdupq_n_s64;
    _mm_set1_ps f32 => __m128: vdupq_n_f32;
    _mm_set1_pd f64 => __m128d: vdupq_n_f64;
}

/// Every processor that people run Linux on has these; `look_at_processor` makes sure.
#[inline(always)]
pub unsafe fn _mm_crc32_u8(check: u32, x: u8) -> u32 {
    __crc32cb(check, x)
}
#[inline(always)]
pub unsafe fn _mm_crc32_u32(check: u32, x: u32) -> u32 {
    __crc32cw(check, x)
}
#[inline(always)]
pub unsafe fn _mm_crc32_u64(check: u64, x: u64) -> u64 {
    __crc32cd(check as u32, x).into()
}
#[inline(always)]
pub unsafe fn _mm_prefetch<const HINT: i32>(p: *const i8) {
    if HINT == _MM_HINT_ET0 {
        core::arch::asm!("prfm pstl1keep, [{}]", in(reg) p, options(nostack, preserves_flags, readonly));
    } else if HINT == _MM_HINT_T0 {
        core::arch::asm!("prfm pldl1keep, [{}]", in(reg) p, options(nostack, preserves_flags, readonly));
    } else {
        core::arch::asm!("prfm pldl2keep, [{}]", in(reg) p, options(nostack, preserves_flags, readonly));
    }
}
