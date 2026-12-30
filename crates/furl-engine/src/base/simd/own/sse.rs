//! The same as `lanes`, in the instructions that x86-64 processors have had since 2009 (Intel) and 2011 (AMD): SSE4.2 and POPCNT. It is for those without AVX2, the first ones with AVX and cheap ones
//! of today that have neither. `tests` compares it with AVX2 and BMI.
use core::arch::x86_64 as own;

use super::*;

/// Those of BMI are little without them.
pub use super::lanes::{_blsr_u64, _bzhi_u32, _bzhi_u64, _pext_u32, _tzcnt_u32, _tzcnt_u64};
/// The processor's own. Every one is named here, so that a kernel that wants another one does not compile: what such a processor lacks would end the program there.
pub use own::{
    _addcarry_u64, _mm_abs_epi8, _mm_abs_epi16, _mm_add_epi8, _mm_add_epi16, _mm_add_epi32, _mm_add_epi64, _mm_add_pd,
    _mm_add_ps, _mm_add_ss, _mm_adds_epi8, _mm_adds_epi16, _mm_adds_epu8, _mm_adds_epu16, _mm_alignr_epi8, _mm_and_pd,
    _mm_and_ps, _mm_and_si128, _mm_andnot_ps, _mm_andnot_si128, _mm_avg_epu16, _mm_blend_epi16, _mm_blend_pd,
    _mm_blend_ps, _mm_blendv_epi8, _mm_castpd_si128, _mm_castsi128_pd, _mm_castsi128_ps, _mm_cmpeq_epi8,
    _mm_cmpeq_epi16, _mm_cmpeq_epi32, _mm_cmpgt_epi8, _mm_cmpgt_epi16, _mm_cmpgt_epi32, _mm_cmpgt_epi64, _mm_cmpgt_pd,
    _mm_crc32_u8, _mm_crc32_u32, _mm_crc32_u64, _mm_cvtepi8_epi16, _mm_cvtepi16_epi32, _mm_cvtepi32_ps,
    _mm_cvtepu8_epi16, _mm_cvtepu16_epi32, _mm_cvtps_epi32, _mm_cvtps_pd, _mm_cvtsd_si32, _mm_cvtsi32_si128,
    _mm_cvtsi64_si128, _mm_cvtsi128_si32, _mm_cvtsi128_si64, _mm_cvtss_f32, _mm_cvtss_si32, _mm_cvttps_epi32,
    _mm_div_pd, _mm_div_ss, _mm_extract_epi64, _mm_hadd_epi32, _mm_hadd_pd, _mm_insert_epi8, _mm_insert_epi16,
    _mm_insert_epi32, _mm_load_si128, _mm_loadh_pd, _mm_loadl_epi64, _mm_loadu_ps, _mm_madd_epi16, _mm_maddubs_epi16,
    _mm_max_epi16, _mm_max_epi32, _mm_max_epu8, _mm_max_epu16, _mm_max_epu32, _mm_max_pd, _mm_max_ps, _mm_max_ss,
    _mm_min_epu8, _mm_min_epu16, _mm_min_epu32, _mm_min_pd, _mm_min_ps, _mm_min_ss, _mm_minpos_epu16, _mm_movehl_ps,
    _mm_movemask_epi8, _mm_movemask_pd, _mm_movemask_ps, _mm_mul_epu32, _mm_mul_pd, _mm_mul_ps, _mm_mulhi_epi16,
    _mm_mulhi_epu16, _mm_mulhrs_epi16, _mm_mullo_epi16, _mm_mullo_epi32, _mm_or_pd, _mm_or_si128, _mm_packs_epi16,
    _mm_packs_epi32, _mm_packus_epi16, _mm_packus_epi32, _mm_pause, _mm_prefetch, _mm_sad_epu8, _mm_set_epi64x,
    _mm_set_sd, _mm_set_ss, _mm_set1_epi8, _mm_set1_epi16, _mm_set1_epi32, _mm_set1_epi64x, _mm_set1_pd, _mm_set1_ps,
    _mm_setr_epi8, _mm_setr_epi16, _mm_setr_epi32, _mm_setr_ps, _mm_setzero_ps, _mm_setzero_si128, _mm_sfence,
    _mm_shuffle_epi8, _mm_shuffle_epi32, _mm_shuffle_pd, _mm_shuffle_ps, _mm_sign_epi8, _mm_sll_epi16, _mm_sll_epi32,
    _mm_sll_epi64, _mm_slli_epi16, _mm_slli_epi32, _mm_slli_epi64, _mm_slli_si128, _mm_sra_epi16, _mm_sra_epi32,
    _mm_srai_epi16, _mm_srai_epi32, _mm_srl_epi16, _mm_srl_epi32, _mm_srl_epi64, _mm_srli_epi16, _mm_srli_epi32,
    _mm_srli_epi64, _mm_srli_si128, _mm_store_si128, _mm_storeh_pd, _mm_storel_epi64, _mm_stream_si128, _mm_sub_epi8,
    _mm_sub_epi16, _mm_sub_epi32, _mm_sub_pd, _mm_sub_ps, _mm_subs_epi16, _mm_subs_epu8, _mm_unpackhi_epi8,
    _mm_unpackhi_epi16, _mm_unpackhi_epi32, _mm_unpackhi_epi64, _mm_unpackhi_pd, _mm_unpacklo_epi8, _mm_unpacklo_epi16,
    _mm_unpacklo_epi32, _mm_unpacklo_epi64, _mm_unpacklo_pd, _mm_xor_ps, _mm_xor_si128,
};

/// Sixteen of these 32 bytes, by their numbers; zero for larger ones.
#[inline(always)]
pub(super) unsafe fn chosen(low: __m128i, high: __m128i, from: [u8; 16]) -> __m128i {
    let from: __m128i = seen(from);
    // what is not meant gets its uppermost bit, and gives zero
    let of_low = _mm_adds_epu8(from, _mm_set1_epi8(0x70));
    let of_high = _mm_adds_epu8(_mm_sub_epi8(from, _mm_set1_epi8(16)), _mm_set1_epi8(0x70));
    _mm_or_si128(_mm_shuffle_epi8(low, of_low), _mm_shuffle_epi8(high, of_high))
}
/// Every number by bits of its own: as four shifts, of which each has the right number in one place.
#[inline(always)]
pub unsafe fn _mm_srlv_epi32(a: __m128i, bits: __m128i) -> __m128i {
    let none = _mm_setzero_si128();
    let (low, high) = (_mm_unpacklo_epi32(bits, none), _mm_unpackhi_epi32(bits, none));
    let (first, second) = (_mm_srl_epi32(a, low), _mm_srl_epi32(a, _mm_unpackhi_epi64(low, low)));
    let (third, fourth) = (_mm_srl_epi32(a, high), _mm_srl_epi32(a, _mm_unpackhi_epi64(high, high)));
    _mm_blend_epi16::<0xcc>(_mm_blend_epi16::<0xf0>(first, third), _mm_blend_epi16::<0xf0>(second, fourth))
}
macro_rules! of_the_second_half {
    ($($name:ident $from:ty => $to:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub(super) unsafe fn $name(a: $from) -> $to {
            let f: fn($from) -> $to = $f;
            f(a)
        }
    )*};
}
of_the_second_half! {
    second_epi8_epi16 __m128i => __m128i: |a| unsafe { _mm_srai_epi16::<8>(_mm_unpackhi_epi8(a, a)) };
    second_epu8_epi16 __m128i => __m128i: |a| unsafe { _mm_unpackhi_epi8(a, _mm_setzero_si128()) };
    second_epi16_epi32 __m128i => __m128i: |a| unsafe { _mm_srai_epi32::<16>(_mm_unpackhi_epi16(a, a)) };
    second_epu16_epi32 __m128i => __m128i: |a| unsafe { _mm_unpackhi_epi16(a, _mm_setzero_si128()) };
    second_ps_pd __m128 => __m128d: |a| unsafe { _mm_cvtps_pd(_mm_movehl_ps(a, a)) };
}
