//! Registers of 32 bytes. Most instructions treat them as two of 16 side by side, so that is what they are here.
use super::*;

/// Both halves by themselves.
macro_rules! halves {
    ($($name:ident $v:ty = $of:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $v, b: $v) -> $v {
            seen([$of(a.0[0], b.0[0]), $of(a.0[1], b.0[1])])
        }
    )*};
}
halves! {
    _mm256_add_epi8 __m256i = _mm_add_epi8;
    _mm256_add_epi16 __m256i = _mm_add_epi16;
    _mm256_add_epi32 __m256i = _mm_add_epi32;
    _mm256_add_epi64 __m256i = _mm_add_epi64;
    _mm256_sub_epi8 __m256i = _mm_sub_epi8;
    _mm256_sub_epi16 __m256i = _mm_sub_epi16;
    _mm256_sub_epi32 __m256i = _mm_sub_epi32;
    _mm256_adds_epi8 __m256i = _mm_adds_epi8;
    _mm256_adds_epi16 __m256i = _mm_adds_epi16;
    _mm256_adds_epu8 __m256i = _mm_adds_epu8;
    _mm256_adds_epu16 __m256i = _mm_adds_epu16;
    _mm256_subs_epi16 __m256i = _mm_subs_epi16;
    _mm256_and_si256 __m256i = _mm_and_si128;
    _mm256_or_si256 __m256i = _mm_or_si128;
    _mm256_xor_si256 __m256i = _mm_xor_si128;
    _mm256_andnot_si256 __m256i = _mm_andnot_si128;
    _mm256_cmpeq_epi8 __m256i = _mm_cmpeq_epi8;
    _mm256_cmpeq_epi16 __m256i = _mm_cmpeq_epi16;
    _mm256_cmpeq_epi32 __m256i = _mm_cmpeq_epi32;
    _mm256_cmpgt_epi8 __m256i = _mm_cmpgt_epi8;
    _mm256_cmpgt_epi16 __m256i = _mm_cmpgt_epi16;
    _mm256_cmpgt_epi32 __m256i = _mm_cmpgt_epi32;
    _mm256_cmpgt_epi64 __m256i = _mm_cmpgt_epi64;
    _mm256_min_epu8 __m256i = _mm_min_epu8;
    _mm256_max_epu8 __m256i = _mm_max_epu8;
    _mm256_min_epu16 __m256i = _mm_min_epu16;
    _mm256_max_epu16 __m256i = _mm_max_epu16;
    _mm256_max_epi16 __m256i = _mm_max_epi16;
    _mm256_min_epu32 __m256i = _mm_min_epu32;
    _mm256_max_epu32 __m256i = _mm_max_epu32;
    _mm256_max_epi32 __m256i = _mm_max_epi32;
    _mm256_mulhi_epu16 __m256i = _mm_mulhi_epu16;
    _mm256_mulhi_epi16 __m256i = _mm_mulhi_epi16;
    _mm256_mullo_epi16 __m256i = _mm_mullo_epi16;
    _mm256_mullo_epi32 __m256i = _mm_mullo_epi32;
    _mm256_mulhrs_epi16 __m256i = _mm_mulhrs_epi16;
    _mm256_avg_epu16 __m256i = _mm_avg_epu16;
    _mm256_srlv_epi32 __m256i = _mm_srlv_epi32;
    _mm256_madd_epi16 __m256i = _mm_madd_epi16;
    _mm256_maddubs_epi16 __m256i = _mm_maddubs_epi16;
    _mm256_mul_epu32 __m256i = _mm_mul_epu32;
    _mm256_sad_epu8 __m256i = _mm_sad_epu8;
    _mm256_hadd_epi32 __m256i = _mm_hadd_epi32;
    _mm256_shuffle_epi8 __m256i = _mm_shuffle_epi8;
    _mm256_unpacklo_epi8 __m256i = _mm_unpacklo_epi8;
    _mm256_unpackhi_epi8 __m256i = _mm_unpackhi_epi8;
    _mm256_unpacklo_epi16 __m256i = _mm_unpacklo_epi16;
    _mm256_unpackhi_epi16 __m256i = _mm_unpackhi_epi16;
    _mm256_unpacklo_epi32 __m256i = _mm_unpacklo_epi32;
    _mm256_unpackhi_epi32 __m256i = _mm_unpackhi_epi32;
    _mm256_unpacklo_epi64 __m256i = _mm_unpacklo_epi64;
    _mm256_unpackhi_epi64 __m256i = _mm_unpackhi_epi64;
    _mm256_packs_epi16 __m256i = _mm_packs_epi16;
    _mm256_packus_epi16 __m256i = _mm_packus_epi16;
    _mm256_packs_epi32 __m256i = _mm_packs_epi32;
    _mm256_packus_epi32 __m256i = _mm_packus_epi32;
    _mm256_add_ps __m256 = _mm_add_ps;
    _mm256_sub_ps __m256 = _mm_sub_ps;
    _mm256_mul_ps __m256 = _mm_mul_ps;
    _mm256_min_ps __m256 = _mm_min_ps;
    _mm256_max_ps __m256 = _mm_max_ps;
    _mm256_and_ps __m256 = _mm_and_ps;
    _mm256_andnot_ps __m256 = _mm_andnot_ps;
    _mm256_xor_ps __m256 = _mm_xor_ps;
    _mm256_add_pd __m256d = _mm_add_pd;
    _mm256_sub_pd __m256d = _mm_sub_pd;
    _mm256_mul_pd __m256d = _mm_mul_pd;
    _mm256_div_pd __m256d = _mm_div_pd;
    _mm256_min_pd __m256d = _mm_min_pd;
    _mm256_max_pd __m256d = _mm_max_pd;
    _mm256_and_pd __m256d = _mm_and_pd;
    _mm256_or_pd __m256d = _mm_or_pd;
    _mm256_unpacklo_pd __m256d = _mm_unpacklo_pd;
    _mm256_unpackhi_pd __m256d = _mm_unpackhi_pd;
    _mm256_hadd_pd __m256d = _mm_hadd_pd;
}
/// The same for a single register, with or without a number that is known beforehand.
macro_rules! halves_of_one {
    ($($name:ident $from:ty => $to:ty = $of:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $from) -> $to {
            seen([$of(a.0[0]), $of(a.0[1])])
        }
    )*};
}
halves_of_one! {
    _mm256_abs_epi8 __m256i => __m256i = _mm_abs_epi8;
    _mm256_abs_epi16 __m256i => __m256i = _mm_abs_epi16;
    _mm256_cvtepi32_ps __m256i => __m256 = _mm_cvtepi32_ps;
    _mm256_cvtps_epi32 __m256 => __m256i = _mm_cvtps_epi32;
    _mm256_cvttps_epi32 __m256 => __m256i = _mm_cvttps_epi32;
}
macro_rules! halves_by_number {
    ($($name:ident = $of:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name<const N: i32>(a: __m256i) -> __m256i {
            seen([$of::<N>(a.0[0]), $of::<N>(a.0[1])])
        }
    )*};
}
halves_by_number! {
    _mm256_slli_epi16 = _mm_slli_epi16;
    _mm256_slli_epi32 = _mm_slli_epi32;
    _mm256_slli_epi64 = _mm_slli_epi64;
    _mm256_srli_epi16 = _mm_srli_epi16;
    _mm256_srli_epi32 = _mm_srli_epi32;
    _mm256_srli_epi64 = _mm_srli_epi64;
    _mm256_srai_epi16 = _mm_srai_epi16;
    _mm256_srai_epi32 = _mm_srai_epi32;
    _mm256_slli_si256 = _mm_slli_si128;
    _mm256_srli_si256 = _mm_srli_si128;
    _mm256_shuffle_epi32 = _mm_shuffle_epi32;
}
macro_rules! halves_by_register {
    ($($name:ident = $of:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m256i, bits: __m128i) -> __m256i {
            seen([$of(a.0[0], bits), $of(a.0[1], bits)])
        }
    )*};
}
halves_by_register! {
    _mm256_srl_epi32 = _mm_srl_epi32;
    _mm256_sra_epi16 = _mm_sra_epi16;
}
#[inline(always)]
pub unsafe fn _mm256_alignr_epi8<const N: i32>(a: __m256i, b: __m256i) -> __m256i {
    seen([_mm_alignr_epi8::<N>(a.0[0], b.0[0]), _mm_alignr_epi8::<N>(a.0[1], b.0[1])])
}
#[inline(always)]
pub unsafe fn _mm256_blend_epi16<const MASK: i32>(a: __m256i, b: __m256i) -> __m256i {
    seen([_mm_blend_epi16::<MASK>(a.0[0], b.0[0]), _mm_blend_epi16::<MASK>(a.0[1], b.0[1])])
}
#[inline(always)]
pub unsafe fn _mm256_blendv_epi8(a: __m256i, b: __m256i, mask: __m256i) -> __m256i {
    seen([_mm_blendv_epi8(a.0[0], b.0[0], mask.0[0]), _mm_blendv_epi8(a.0[1], b.0[1], mask.0[1])])
}
#[inline(always)]
pub unsafe fn _mm256_shuffle_ps<const ORDER: i32>(a: __m256, b: __m256) -> __m256 {
    seen([_mm_shuffle_ps::<ORDER>(a.0[0], b.0[0]), _mm_shuffle_ps::<ORDER>(a.0[1], b.0[1])])
}

// ---- in and out

#[inline(always)]
pub unsafe fn _mm256_setzero_si256() -> __m256i {
    seen([_mm_setzero_si128(); 2])
}
#[inline(always)]
pub unsafe fn _mm256_setzero_ps() -> __m256 {
    seen([_mm_setzero_ps(); 2])
}
#[inline(always)]
pub unsafe fn _mm256_setzero_pd() -> __m256d {
    seen([_mm_set1_pd(0.0); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_epi8(x: i8) -> __m256i {
    seen([_mm_set1_epi8(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_epi16(x: i16) -> __m256i {
    seen([_mm_set1_epi16(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_epi32(x: i32) -> __m256i {
    seen([_mm_set1_epi32(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_epi64x(x: i64) -> __m256i {
    seen([_mm_set1_epi64x(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_ps(x: f32) -> __m256 {
    seen([_mm_set1_ps(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set1_pd(x: f64) -> __m256d {
    seen([_mm_set1_pd(x); 2])
}
#[inline(always)]
pub unsafe fn _mm256_set_m128i(high: __m128i, low: __m128i) -> __m256i {
    seen([low, high])
}
#[inline(always)]
pub unsafe fn _mm256_set_epi64x(d: i64, c: i64, b: i64, a: i64) -> __m256i {
    seen([a, b, c, d])
}
macro_rules! in_order {
    ($name:ident $t:ty => $v:ty: $($x:ident)*) => {
        #[inline(always)]
        pub unsafe fn $name($($x: $t),*) -> $v {
            seen([$($x),*])
        }
    };
}
in_order!(_mm256_setr_epi32 i32 => __m256i: a b c d e f g h);
in_order!(_mm256_setr_epi16 i16 => __m256i: a b c d e f g h i j k l m n o p);
in_order!(_mm256_setr_epi8 i8 => __m256i: a b c d e f g h i j k l m n o p a2 b2 c2 d2 e2 f2 g2 h2 i2 j2 k2 l2 m2 n2 o2 p2);
in_order!(_mm256_setr_ps f32 => __m256: a b c d e f g h);
in_order!(_mm256_setr_pd f64 => __m256d: a b c d);

/// From memory and back. The first two need a place that is a multiple of 32.
macro_rules! memory {
    ($($load:ident $store:ident $loadu:ident $storeu:ident $v:ty, $p:ty;)*) => {$(
        #[inline(always)]
        pub unsafe fn $load(p: *const $p) -> $v {
            p.cast::<$v>().read()
        }
        #[inline(always)]
        pub unsafe fn $store(p: *mut $p, a: $v) {
            p.cast::<$v>().write(a);
        }
        #[inline(always)]
        pub unsafe fn $loadu(p: *const $p) -> $v {
            p.cast::<$v>().read_unaligned()
        }
        #[inline(always)]
        pub unsafe fn $storeu(p: *mut $p, a: $v) {
            p.cast::<$v>().write_unaligned(a);
        }
    )*};
}
memory! {
    _mm256_load_si256 _mm256_store_si256 _mm256_loadu_si256 _mm256_storeu_si256 __m256i, __m256i;
    _mm256_load_ps _mm256_store_ps _mm256_loadu_ps _mm256_storeu_ps __m256, f32;
    _mm256_load_pd _mm256_store_pd _mm256_loadu_pd _mm256_storeu_pd __m256d, f64;
}
#[inline(always)]
pub unsafe fn _mm256_stream_si256(p: *mut __m256i, a: __m256i) {
    _mm_stream_si128(p.cast(), a.0[0]);
    _mm_stream_si128(p.cast::<__m128i>().add(1), a.0[1]);
}
#[inline(always)]
pub unsafe fn _mm256_testz_si256(a: __m256i, b: __m256i) -> i32 {
    let both: [u64; 4] = seen(_mm256_and_si256(a, b));
    i32::from(both[0] | both[1] | both[2] | both[3] == 0)
}
#[cfg(not(target_arch = "aarch64"))]
#[inline(always)]
pub unsafe fn _mm256_movemask_epi8(a: __m256i) -> i32 {
    _mm_movemask_epi8(a.0[0]) | _mm_movemask_epi8(a.0[1]) << 16
}
#[inline(always)]
pub unsafe fn _mm256_movemask_ps(a: __m256) -> i32 {
    _mm_movemask_ps(a.0[0]) | _mm_movemask_ps(a.0[1]) << 4
}
#[inline(always)]
pub unsafe fn _mm256_movemask_pd(a: __m256d) -> i32 {
    _mm_movemask_pd(a.0[0]) | _mm_movemask_pd(a.0[1]) << 2
}
#[inline(always)]
pub unsafe fn _mm256_cvtss_f32(a: __m256) -> f32 {
    _mm_cvtss_f32(a.0[0])
}
#[inline(always)]
pub unsafe fn _mm256_cvtsd_f64(a: __m256d) -> f64 {
    seen::<_, [f64; 4]>(a)[0]
}

// ---- over the border between the halves

/// The same half twice.
macro_rules! twice {
    ($($name:ident $from:ty => $to:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $from) -> $to {
            let f: fn($from) -> _ = $f;
            seen([f(a); 2])
        }
    )*};
}
twice! {
    _mm256_broadcastsi128_si256 __m128i => __m256i: |a| a;
    _mm256_broadcastb_epi8 __m128i => __m256i: |a| unsafe { _mm_set1_epi8(_mm_cvtsi128_si32(a) as i8) };
    _mm256_broadcastw_epi16 __m128i => __m256i: |a| unsafe { _mm_set1_epi16(_mm_cvtsi128_si32(a) as i16) };
    _mm256_broadcastss_ps __m128 => __m256: |a| unsafe { _mm_set1_ps(_mm_cvtss_f32(a)) };
    _mm256_broadcast_ss &f32 => __m256: |a| unsafe { _mm_set1_ps(*a) };
    _mm256_broadcast_sd &f64 => __m256d: |a| unsafe { _mm_set1_pd(*a) };
}
#[inline(always)]
pub unsafe fn _mm256_castsi256_si128(a: __m256i) -> __m128i {
    a.0[0]
}
#[inline(always)]
pub unsafe fn _mm256_castps256_ps128(a: __m256) -> __m128 {
    a.0[0]
}
/// What the second half is nobody may rely on.
#[inline(always)]
pub unsafe fn _mm256_castsi128_si256(a: __m128i) -> __m256i {
    _mm256_zextsi128_si256(a)
}
#[inline(always)]
pub unsafe fn _mm256_castps128_ps256(a: __m128) -> __m256 {
    seen([a, _mm_setzero_ps()])
}
#[inline(always)]
pub unsafe fn _mm256_zextsi128_si256(a: __m128i) -> __m256i {
    seen([a, _mm_setzero_si128()])
}
#[inline(always)]
pub unsafe fn _mm256_castsi256_ps(a: __m256i) -> __m256 {
    seen(a)
}
#[inline(always)]
pub unsafe fn _mm256_castsi256_pd(a: __m256i) -> __m256d {
    seen(a)
}
#[inline(always)]
pub unsafe fn _mm256_castps_si256(a: __m256) -> __m256i {
    seen(a)
}
#[inline(always)]
pub unsafe fn _mm256_castpd_si256(a: __m256d) -> __m256i {
    seen(a)
}
#[inline(always)]
pub unsafe fn _mm256_extracti128_si256<const I: i32>(a: __m256i) -> __m128i {
    a.0[I as usize & 1]
}
#[inline(always)]
pub unsafe fn _mm256_extractf128_ps<const I: i32>(a: __m256) -> __m128 {
    a.0[I as usize & 1]
}
#[inline(always)]
pub unsafe fn _mm256_inserti128_si256<const I: i32>(a: __m256i, b: __m128i) -> __m256i {
    seen(if I & 1 == 0 { [b, a.0[1]] } else { [a.0[0], b] })
}
#[inline(always)]
pub unsafe fn _mm256_insertf128_ps<const I: i32>(a: __m256, b: __m128) -> __m256 {
    seen(if I & 1 == 0 { [b, a.0[1]] } else { [a.0[0], b] })
}
/// Two of the four halves, or zeros.
#[inline(always)]
pub unsafe fn _mm256_permute2x128_si256<const ORDER: i32>(a: __m256i, b: __m256i) -> __m256i {
    let one = |i: i32| match i & 11 {
        0 => a.0[0],
        1 => a.0[1],
        2 => b.0[0],
        3 => b.0[1],
        _ => _mm_setzero_si128(),
    };
    seen([one(ORDER), one(ORDER >> 4)])
}
#[inline(always)]
pub unsafe fn _mm256_permute2f128_pd<const ORDER: i32>(a: __m256d, b: __m256d) -> __m256d {
    seen(_mm256_permute2x128_si256::<ORDER>(seen(a), seen(b)))
}
#[inline(always)]
pub unsafe fn _mm256_permute4x64_epi64<const ORDER: i32>(a: __m256i) -> __m256i {
    let a: [u64; 4] = seen(a);
    seen([
        a[(ORDER & 3) as usize],
        a[(ORDER >> 2 & 3) as usize],
        a[(ORDER >> 4 & 3) as usize],
        a[(ORDER >> 6 & 3) as usize],
    ])
}
#[inline(always)]
pub unsafe fn _mm256_permute4x64_pd<const ORDER: i32>(a: __m256d) -> __m256d {
    let a: [f64; 4] = seen(a);
    seen([
        a[(ORDER & 3) as usize],
        a[(ORDER >> 2 & 3) as usize],
        a[(ORDER >> 4 & 3) as usize],
        a[(ORDER >> 6 & 3) as usize],
    ])
}
/// Two bits for each half.
#[inline(always)]
pub unsafe fn _mm256_shuffle_pd<const ORDER: i32>(a: __m256d, b: __m256d) -> __m256d {
    let (a, b): ([f64; 4], [f64; 4]) = (seen(a), seen(b));
    let bit = |i: i32| (ORDER >> i & 1) as usize;
    seen([a[bit(0)], b[bit(1)], a[2 + bit(2)], b[2 + bit(3)]])
}
#[inline(always)]
pub unsafe fn _mm256_permute_pd<const ORDER: i32>(a: __m256d) -> __m256d {
    _mm256_shuffle_pd::<ORDER>(a, a)
}
macro_rules! blends {
    ($($name:ident $v:ty, $t:ty, $n:literal;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name<const MASK: i32>(a: $v, b: $v) -> $v {
            let (mut r, b): ([$t; $n], [$t; $n]) = (seen(a), seen(b));
            for i in 0..$n {
                if MASK >> i & 1 != 0 {
                    r[i] = b[i];
                }
            }
            seen(r)
        }
    )*};
}
blends! {
    _mm256_blend_ps __m256, f32, 8;
    _mm256_blend_pd __m256d, f64, 4;
}
#[inline(always)]
pub unsafe fn _mm256_cmp_pd<const HOW: i32>(a: __m256d, b: __m256d) -> __m256d {
    const { assert!(HOW == _CMP_GT_OQ, "nobody has needed another one yet") };
    seen([_mm_cmpgt_pd(a.0[0], b.0[0]), _mm_cmpgt_pd(a.0[1], b.0[1])])
}
/// Any of eight numbers of 32 bits, wherever they stand.
#[inline(always)]
pub unsafe fn _mm256_permutevar8x32_epi32(a: __m256i, from: __m256i) -> __m256i {
    // four bytes for each number
    let bytes = |from: __m128i| {
        let first = _mm_mullo_epi32(_mm_and_si128(from, _mm_set1_epi32(7)), _mm_set1_epi32(0x0404_0404));
        _mm_add_epi8(first, _mm_set1_epi32(0x0302_0100))
    };
    seen([chosen(a.0[0], a.0[1], seen(bytes(from.0[0]))), chosen(a.0[0], a.0[1], seen(bytes(from.0[1])))])
}
#[inline(always)]
pub unsafe fn _mm256_permutevar8x32_ps(a: __m256, from: __m256i) -> __m256 {
    seen(_mm256_permutevar8x32_epi32(seen(a), from))
}
macro_rules! widened {
    ($($name:ident = $low:ident $high:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m128i) -> __m256i {
            seen([$low(a), $high(a)])
        }
    )*};
}
widened! {
    _mm256_cvtepi8_epi16 = _mm_cvtepi8_epi16 second_epi8_epi16;
    _mm256_cvtepu8_epi16 = _mm_cvtepu8_epi16 second_epu8_epi16;
    _mm256_cvtepi16_epi32 = _mm_cvtepi16_epi32 second_epi16_epi32;
    _mm256_cvtepu16_epi32 = _mm_cvtepu16_epi32 second_epu16_epi32;
}
#[inline(always)]
pub unsafe fn _mm256_cvtepu8_epi32(a: __m128i) -> __m256i {
    _mm256_cvtepu16_epi32(_mm_cvtepu8_epi16(a))
}
#[inline(always)]
pub unsafe fn _mm256_cvtps_pd(a: __m128) -> __m256d {
    seen([_mm_cvtps_pd(a), second_ps_pd(a)])
}
