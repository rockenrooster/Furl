//! What the instructions do, number by number. The words are those of Intel's manual, the code is ours.
use super::*;

/// For two registers with numbers of a kind side by side.
macro_rules! of_two {
    ($($name:ident $t:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m128i, b: __m128i) -> __m128i {
            const N: usize = 16 / size_of::<$t>();
            let (a, b): ([$t; N], [$t; N]) = (seen(a), seen(b));
            let f: fn($t, $t) -> $t = $f;
            let mut r = a;
            for i in 0..N {
                r[i] = f(a[i], b[i]);
            }
            seen(r)
        }
    )*};
}
of_two! {
    _mm_add_epi8 u8: |a, b| a.wrapping_add(b);
    _mm_add_epi16 u16: |a, b| a.wrapping_add(b);
    _mm_add_epi32 u32: |a, b| a.wrapping_add(b);
    _mm_add_epi64 u64: |a, b| a.wrapping_add(b);
    _mm_sub_epi8 u8: |a, b| a.wrapping_sub(b);
    _mm_sub_epi16 u16: |a, b| a.wrapping_sub(b);
    _mm_sub_epi32 u32: |a, b| a.wrapping_sub(b);
    _mm_adds_epi8 i8: |a, b| a.saturating_add(b);
    _mm_adds_epi16 i16: |a, b| a.saturating_add(b);
    _mm_adds_epu8 u8: |a, b| a.saturating_add(b);
    _mm_adds_epu16 u16: |a, b| a.saturating_add(b);
    _mm_subs_epi16 i16: |a, b| a.saturating_sub(b);
    _mm_subs_epu8 u8: |a, b| a.saturating_sub(b);
    _mm_and_si128 u64: |a, b| a & b;
    _mm_or_si128 u64: |a, b| a | b;
    _mm_xor_si128 u64: |a, b| a ^ b;
    _mm_andnot_si128 u64: |a, b| !a & b;
    _mm_cmpeq_epi8 u8: |a, b| if a == b { !0 } else { 0 };
    _mm_cmpeq_epi16 u16: |a, b| if a == b { !0 } else { 0 };
    _mm_cmpeq_epi32 u32: |a, b| if a == b { !0 } else { 0 };
    _mm_cmpgt_epi8 i8: |a, b| if a > b { !0 } else { 0 };
    _mm_cmpgt_epi16 i16: |a, b| if a > b { !0 } else { 0 };
    _mm_cmpgt_epi32 i32: |a, b| if a > b { !0 } else { 0 };
    _mm_cmpgt_epi64 i64: |a, b| if a > b { !0 } else { 0 };
    _mm_min_epu8 u8: |a, b| a.min(b);
    _mm_max_epu8 u8: |a, b| a.max(b);
    _mm_min_epu16 u16: |a, b| a.min(b);
    _mm_max_epu16 u16: |a, b| a.max(b);
    _mm_max_epi16 i16: |a, b| a.max(b);
    _mm_min_epu32 u32: |a, b| a.min(b);
    _mm_max_epu32 u32: |a, b| a.max(b);
    _mm_max_epi32 i32: |a, b| a.max(b);
    _mm_mulhi_epu16 u16: |a, b| ((u32::from(a) * u32::from(b)) >> 16) as u16;
    _mm_mulhi_epi16 i16: |a, b| ((i32::from(a) * i32::from(b)) >> 16) as i16;
    _mm_mullo_epi16 u16: |a, b| a.wrapping_mul(b);
    _mm_mullo_epi32 u32: |a, b| a.wrapping_mul(b);
    _mm_mulhrs_epi16 i16: |a, b| ((((i32::from(a) * i32::from(b)) >> 14) + 1) >> 1) as i16;
    _mm_avg_epu16 u16: |a, b| ((u32::from(a) + u32::from(b) + 1) >> 1) as u16;
    _mm_sign_epi8 i8: |a, b| if b < 0 { a.wrapping_neg() } else if b == 0 { 0 } else { a };
    _mm_srlv_epi32 u32: |a, b| a.checked_shr(b).unwrap_or(0);
}

/// For one register.
macro_rules! of_one {
    ($($name:ident $t:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m128i) -> __m128i {
            let mut r: [$t; 16 / size_of::<$t>()] = seen(a);
            let f: fn($t) -> $t = $f;
            r.iter_mut().for_each(|x| *x = f(*x));
            seen(r)
        }
    )*};
}
of_one! {
    _mm_abs_epi8 i8: |a| a.wrapping_abs();
    _mm_abs_epi16 i16: |a| a.wrapping_abs();
}

/// By a number of bits that is known beforehand, and by one from a register.
macro_rules! shifts {
    ($($name:ident $by:ident $t:ty: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name<const BITS: i32>(a: __m128i) -> __m128i {
            shifted::<$t, { 16 / size_of::<$t>() }>(a, BITS as u8 as u64, $f)
        }
        #[inline(always)]
        pub unsafe fn $by(a: __m128i, bits: __m128i) -> __m128i {
            shifted::<$t, { 16 / size_of::<$t>() }>(a, seen::<_, [u64; 2]>(bits)[0], $f)
        }
    )*};
}
#[inline(always)]
unsafe fn shifted<T: Copy, const N: usize>(a: __m128i, bits: u64, f: fn(T, u32) -> T) -> __m128i {
    let mut r: [T; N] = seen(a);
    r.iter_mut().for_each(|x| *x = f(*x, bits.min(64) as u32));
    seen(r)
}
shifts! {
    _mm_slli_epi16 _mm_sll_epi16 u16: |a, n| a.checked_shl(n).unwrap_or(0);
    _mm_slli_epi32 _mm_sll_epi32 u32: |a, n| a.checked_shl(n).unwrap_or(0);
    _mm_slli_epi64 _mm_sll_epi64 u64: |a, n| a.checked_shl(n).unwrap_or(0);
    _mm_srli_epi16 _mm_srl_epi16 u16: |a, n| a.checked_shr(n).unwrap_or(0);
    _mm_srli_epi32 _mm_srl_epi32 u32: |a, n| a.checked_shr(n).unwrap_or(0);
    _mm_srli_epi64 _mm_srl_epi64 u64: |a, n| a.checked_shr(n).unwrap_or(0);
    _mm_srai_epi16 _mm_sra_epi16 i16: |a, n| a >> n.min(15);
    _mm_srai_epi32 _mm_sra_epi32 i32: |a, n| a >> n.min(31);
}

// ---- bytes from other places

/// Sixteen of these 32 bytes, by their numbers; zero for larger ones.
#[inline(always)]
pub(super) unsafe fn chosen(low: __m128i, high: __m128i, from: [u8; 16]) -> __m128i {
    let all: [u8; 32] = seen([low, high]);
    seen(from.map(|i| if i < 32 { all[usize::from(i)] } else { 0 }))
}
/// n, n + 1, ...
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
pub unsafe fn _mm_shuffle_epi8(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([u8; 16], [u8; 16]) = (seen(a), seen(b));
    seen(b.map(|i| if i & 0x80 != 0 { 0 } else { a[usize::from(i & 15)] }))
}
#[inline(always)]
pub unsafe fn _mm_shuffle_epi32<const ORDER: i32>(a: __m128i) -> __m128i {
    let a: [u32; 4] = seen(a);
    seen([
        a[(ORDER & 3) as usize],
        a[(ORDER >> 2 & 3) as usize],
        a[(ORDER >> 4 & 3) as usize],
        a[(ORDER >> 6 & 3) as usize],
    ])
}
#[inline(always)]
pub unsafe fn _mm_blend_epi16<const MASK: i32>(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([u16; 8], [u16; 8]) = (seen(a), seen(b));
    let mut r = a;
    for i in 0..8 {
        if MASK >> i & 1 != 0 {
            r[i] = b[i];
        }
    }
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_blendv_epi8(a: __m128i, b: __m128i, mask: __m128i) -> __m128i {
    let (a, b, mask): ([u8; 16], [u8; 16], [u8; 16]) = (seen(a), seen(b), seen(mask));
    let mut r = a;
    for i in 0..16 {
        if mask[i] & 0x80 != 0 {
            r[i] = b[i];
        }
    }
    seen(r)
}
macro_rules! unpacks {
    ($($low:ident $high:ident $t:ty, $n:literal;)*) => {$(
        #[inline(always)]
        pub unsafe fn $low(a: __m128i, b: __m128i) -> __m128i {
            zipped::<$t, $n>(a, b, 0)
        }
        #[inline(always)]
        pub unsafe fn $high(a: __m128i, b: __m128i) -> __m128i {
            zipped::<$t, $n>(a, b, $n / 2)
        }
    )*};
}
#[inline(always)]
unsafe fn zipped<T: Copy, const N: usize>(a: __m128i, b: __m128i, first: usize) -> __m128i {
    let (a, b): ([T; N], [T; N]) = (seen(a), seen(b));
    let mut r = a;
    for i in 0..N / 2 {
        r[2 * i] = a[first + i];
        r[2 * i + 1] = b[first + i];
    }
    seen(r)
}
unpacks! {
    _mm_unpacklo_epi8 _mm_unpackhi_epi8 u8, 16;
    _mm_unpacklo_epi16 _mm_unpackhi_epi16 u16, 8;
    _mm_unpacklo_epi32 _mm_unpackhi_epi32 u32, 4;
    _mm_unpacklo_epi64 _mm_unpackhi_epi64 u64, 2;
}
macro_rules! packs {
    ($($name:ident $from:ty => $to:ty, $n:literal;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m128i, b: __m128i) -> __m128i {
            let all: [$from; 2 * $n] = seen([a, b]);
            seen(all.map(|x| x.clamp(<$to>::MIN as $from, <$to>::MAX as $from) as $to))
        }
    )*};
}
packs! {
    _mm_packs_epi16 i16 => i8, 8;
    _mm_packus_epi16 i16 => u8, 8;
    _mm_packs_epi32 i32 => i16, 4;
    _mm_packus_epi32 i32 => u16, 4;
}

// ---- sums and products of neighbours

#[inline(always)]
pub unsafe fn _mm_madd_epi16(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([i16; 8], [i16; 8]) = (seen(a), seen(b));
    let product = |i: usize| i32::from(a[i]) * i32::from(b[i]);
    seen([0, 2, 4, 6].map(|i| product(i).wrapping_add(product(i + 1))))
}
/// Numbers without a sign in a, with one in b.
#[inline(always)]
pub unsafe fn _mm_maddubs_epi16(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([u8; 16], [i8; 16]) = (seen(a), seen(b));
    let product = |i: usize| i16::from(a[i]) * i16::from(b[i]);
    seen([0, 2, 4, 6, 8, 10, 12, 14].map(|i| product(i).saturating_add(product(i + 1))))
}
#[inline(always)]
pub unsafe fn _mm_mul_epu32(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([u32; 4], [u32; 4]) = (seen(a), seen(b));
    seen([u64::from(a[0]) * u64::from(b[0]), u64::from(a[2]) * u64::from(b[2])])
}
#[inline(always)]
pub unsafe fn _mm_sad_epu8(a: __m128i, b: __m128i) -> __m128i {
    let (a, b): ([u8; 16], [u8; 16]) = (seen(a), seen(b));
    seen([0, 8].map(|first| (first..first + 8).map(|i| u64::from(a[i].abs_diff(b[i]))).sum::<u64>()))
}
#[inline(always)]
pub unsafe fn _mm_hadd_epi32(a: __m128i, b: __m128i) -> __m128i {
    let all: [u32; 8] = seen([a, b]);
    seen([0, 2, 4, 6].map(|i| all[i].wrapping_add(all[i + 1])))
}
/// The smallest number, and where it stands first.
#[inline(always)]
pub unsafe fn _mm_minpos_epu16(a: __m128i) -> __m128i {
    let a: [u16; 8] = seen(a);
    let mut best = 0;
    for i in 1..8 {
        if a[i] < a[best] {
            best = i;
        }
    }
    seen([a[best], best as u16, 0, 0, 0, 0, 0, 0])
}

// ---- in and out

#[inline(always)]
pub unsafe fn _mm_movemask_epi8(a: __m128i) -> i32 {
    let a: [u8; 16] = seen(a);
    (0..16).fold(0, |r, i| r | i32::from(a[i] >> 7) << i)
}
#[inline(always)]
pub unsafe fn _mm_setzero_si128() -> __m128i {
    seen([0u8; 16])
}
#[inline(always)]
pub unsafe fn _mm_set1_epi8(x: i8) -> __m128i {
    seen([x; 16])
}
#[inline(always)]
pub unsafe fn _mm_set1_epi16(x: i16) -> __m128i {
    seen([x; 8])
}
#[inline(always)]
pub unsafe fn _mm_set1_epi32(x: i32) -> __m128i {
    seen([x; 4])
}
#[inline(always)]
pub unsafe fn _mm_set1_epi64x(x: i64) -> __m128i {
    seen([x; 2])
}
#[inline(always)]
pub unsafe fn _mm_set_epi64x(high: i64, low: i64) -> __m128i {
    seen([low, high])
}
#[inline(always)]
pub unsafe fn _mm_setr_epi32(a: i32, b: i32, c: i32, d: i32) -> __m128i {
    seen([a, b, c, d])
}
#[inline(always)]
pub unsafe fn _mm_setr_epi16(a: i16, b: i16, c: i16, d: i16, e: i16, f: i16, g: i16, h: i16) -> __m128i {
    seen([a, b, c, d, e, f, g, h])
}
#[inline(always)]
pub unsafe fn _mm_setr_epi8(
    a: i8, b: i8, c: i8, d: i8, e: i8, f: i8, g: i8, h: i8, i: i8, j: i8, k: i8, l: i8, m: i8, n: i8, o: i8, p: i8,
) -> __m128i {
    seen([a, b, c, d, e, f, g, h, i, j, k, l, m, n, o, p])
}
#[inline(always)]
pub unsafe fn _mm_cvtsi32_si128(x: i32) -> __m128i {
    seen([x, 0, 0, 0])
}
#[inline(always)]
pub unsafe fn _mm_cvtsi64_si128(x: i64) -> __m128i {
    seen([x, 0])
}
#[inline(always)]
pub unsafe fn _mm_cvtsi128_si32(a: __m128i) -> i32 {
    seen::<_, [i32; 4]>(a)[0]
}
#[inline(always)]
pub unsafe fn _mm_cvtsi128_si64(a: __m128i) -> i64 {
    seen::<_, [i64; 2]>(a)[0]
}
#[inline(always)]
pub unsafe fn _mm_extract_epi64<const I: i32>(a: __m128i) -> i64 {
    seen::<_, [i64; 2]>(a)[I as usize & 1]
}
#[inline(always)]
pub unsafe fn _mm_insert_epi8<const I: i32>(a: __m128i, x: i32) -> __m128i {
    let mut r: [i8; 16] = seen(a);
    r[I as usize & 15] = x as i8;
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_insert_epi16<const I: i32>(a: __m128i, x: i32) -> __m128i {
    let mut r: [i16; 8] = seen(a);
    r[I as usize & 7] = x as i16;
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_insert_epi32<const I: i32>(a: __m128i, x: i32) -> __m128i {
    let mut r: [i32; 4] = seen(a);
    r[I as usize & 3] = x;
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_load_si128(p: *const __m128i) -> __m128i {
    p.read()
}
#[inline(always)]
pub unsafe fn _mm_store_si128(p: *mut __m128i, a: __m128i) {
    p.write(a);
}
/// Past the caches, where a processor can do that.
#[inline(always)]
pub unsafe fn _mm_stream_si128(p: *mut __m128i, a: __m128i) {
    p.write(a);
}
#[inline(always)]
pub unsafe fn _mm_loadl_epi64(p: *const __m128i) -> __m128i {
    _mm_cvtsi64_si128(p.cast::<i64>().read_unaligned())
}
#[inline(always)]
pub unsafe fn _mm_storel_epi64(p: *mut __m128i, a: __m128i) {
    p.cast::<i64>().write_unaligned(_mm_cvtsi128_si64(a));
}
/// The first half with larger numbers, and the second one.
macro_rules! widens {
    ($($low:ident $high:ident $from:ty => $to:ty, $n:literal;)*) => {$(
        #[inline(always)]
        pub unsafe fn $low(a: __m128i) -> __m128i {
            let a: [$from; 2 * $n] = seen(a);
            seen(core::array::from_fn::<$to, $n, _>(|i| a[i] as $to))
        }
        #[inline(always)]
        pub(super) unsafe fn $high(a: __m128i) -> __m128i {
            let a: [$from; 2 * $n] = seen(a);
            seen(core::array::from_fn::<$to, $n, _>(|i| a[$n + i] as $to))
        }
    )*};
}
widens! {
    _mm_cvtepi8_epi16 second_epi8_epi16 i8 => i16, 8;
    _mm_cvtepu8_epi16 second_epu8_epi16 u8 => u16, 8;
    _mm_cvtepi16_epi32 second_epi16_epi32 i16 => i32, 4;
    _mm_cvtepu16_epi32 second_epu16_epi32 u16 => u32, 4;
}

// ---- numbers with a point

macro_rules! of_two_floats {
    ($($name:ident $v:ty, $t:ty, $n:literal: $f:expr;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $v, b: $v) -> $v {
            let (a, b): ([$t; $n], [$t; $n]) = (seen(a), seen(b));
            let f: fn($t, $t) -> $t = $f;
            let mut r = a;
            for i in 0..$n {
                r[i] = f(a[i], b[i]);
            }
            seen(r)
        }
    )*};
}
of_two_floats! {
    _mm_add_ps __m128, f32, 4: |a, b| a + b;
    _mm_sub_ps __m128, f32, 4: |a, b| a - b;
    _mm_mul_ps __m128, f32, 4: |a, b| a * b;
    // the second one if they are equal, or if one of them is no number
    _mm_min_ps __m128, f32, 4: |a, b| if a < b { a } else { b };
    _mm_max_ps __m128, f32, 4: |a, b| if a > b { a } else { b };
    _mm_and_ps __m128, u32, 4: |a, b| a & b;
    _mm_andnot_ps __m128, u32, 4: |a, b| !a & b;
    _mm_xor_ps __m128, u32, 4: |a, b| a ^ b;
    _mm_add_pd __m128d, f64, 2: |a, b| a + b;
    _mm_sub_pd __m128d, f64, 2: |a, b| a - b;
    _mm_mul_pd __m128d, f64, 2: |a, b| a * b;
    _mm_div_pd __m128d, f64, 2: |a, b| a / b;
    _mm_min_pd __m128d, f64, 2: |a, b| if a < b { a } else { b };
    _mm_max_pd __m128d, f64, 2: |a, b| if a > b { a } else { b };
    _mm_and_pd __m128d, u64, 2: |a, b| a & b;
    _mm_or_pd __m128d, u64, 2: |a, b| a | b;
}
/// Larger ones than there are become the smallest one, and so does what is no number.
#[inline(always)]
fn whole(x: f64) -> i32 {
    if (-2_147_483_648.0..2_147_483_648.0).contains(&x) { x as i32 } else { i32::MIN }
}
#[inline(always)]
pub unsafe fn _mm_cvtps_epi32(a: __m128) -> __m128i {
    seen(seen::<_, [f32; 4]>(a).map(|x| whole(f64::from(x).round_ties_even())))
}
#[inline(always)]
pub unsafe fn _mm_cvttps_epi32(a: __m128) -> __m128i {
    seen(seen::<_, [f32; 4]>(a).map(|x| whole(f64::from(x).trunc())))
}
#[inline(always)]
pub unsafe fn _mm_cvtepi32_ps(a: __m128i) -> __m128 {
    seen(seen::<_, [i32; 4]>(a).map(|x| x as f32))
}
#[inline(always)]
pub unsafe fn _mm_cvtps_pd(a: __m128) -> __m128d {
    let a: [f32; 4] = seen(a);
    seen([f64::from(a[0]), f64::from(a[1])])
}
#[inline(always)]
pub(super) unsafe fn second_ps_pd(a: __m128) -> __m128d {
    let a: [f32; 4] = seen(a);
    seen([f64::from(a[2]), f64::from(a[3])])
}
#[inline(always)]
pub unsafe fn _mm_cvtss_si32(a: __m128) -> i32 {
    whole(f64::from(_mm_cvtss_f32(a)).round_ties_even())
}
#[inline(always)]
pub unsafe fn _mm_cvtsd_si32(a: __m128d) -> i32 {
    whole(seen::<_, [f64; 2]>(a)[0].round_ties_even())
}
#[inline(always)]
pub unsafe fn _mm_cvtss_f32(a: __m128) -> f32 {
    seen::<_, [f32; 4]>(a)[0]
}
#[inline(always)]
pub unsafe fn _mm_setzero_ps() -> __m128 {
    seen([0f32; 4])
}
#[inline(always)]
pub unsafe fn _mm_set1_ps(x: f32) -> __m128 {
    seen([x; 4])
}
#[inline(always)]
pub unsafe fn _mm_set_ss(x: f32) -> __m128 {
    seen([x, 0.0, 0.0, 0.0])
}
#[inline(always)]
pub unsafe fn _mm_setr_ps(a: f32, b: f32, c: f32, d: f32) -> __m128 {
    seen([a, b, c, d])
}
#[inline(always)]
pub unsafe fn _mm_set1_pd(x: f64) -> __m128d {
    seen([x; 2])
}
#[inline(always)]
pub unsafe fn _mm_set_sd(x: f64) -> __m128d {
    seen([x, 0.0])
}
#[inline(always)]
pub unsafe fn _mm_loadu_ps(p: *const f32) -> __m128 {
    p.cast::<__m128>().read_unaligned()
}
#[inline(always)]
pub unsafe fn _mm_loadh_pd(a: __m128d, p: *const f64) -> __m128d {
    seen([seen::<_, [f64; 2]>(a)[0], p.read_unaligned()])
}
#[inline(always)]
pub unsafe fn _mm_storeh_pd(p: *mut f64, a: __m128d) {
    p.write_unaligned(seen::<_, [f64; 2]>(a)[1]);
}
/// The first number alone; the others stay.
macro_rules! of_the_first {
    ($($name:ident $all:ident;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: __m128, b: __m128) -> __m128 {
            let (mut r, x): ([f32; 4], [f32; 4]) = (seen(a), seen($all(a, b)));
            r[0] = x[0];
            seen(r)
        }
    )*};
}
of_the_first! {
    _mm_add_ss _mm_add_ps;
    _mm_min_ss _mm_min_ps;
    _mm_max_ss _mm_max_ps;
}
#[inline(always)]
pub unsafe fn _mm_div_ss(a: __m128, b: __m128) -> __m128 {
    let mut r: [f32; 4] = seen(a);
    r[0] /= seen::<_, [f32; 4]>(b)[0];
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_movehl_ps(a: __m128, b: __m128) -> __m128 {
    let (a, b): ([f32; 4], [f32; 4]) = (seen(a), seen(b));
    seen([b[2], b[3], a[2], a[3]])
}
#[inline(always)]
pub unsafe fn _mm_shuffle_ps<const ORDER: i32>(a: __m128, b: __m128) -> __m128 {
    let (a, b): ([f32; 4], [f32; 4]) = (seen(a), seen(b));
    seen([
        a[(ORDER & 3) as usize],
        a[(ORDER >> 2 & 3) as usize],
        b[(ORDER >> 4 & 3) as usize],
        b[(ORDER >> 6 & 3) as usize],
    ])
}
#[inline(always)]
pub unsafe fn _mm_blend_ps<const MASK: i32>(a: __m128, b: __m128) -> __m128 {
    let (mut r, b): ([f32; 4], [f32; 4]) = (seen(a), seen(b));
    for i in 0..4 {
        if MASK >> i & 1 != 0 {
            r[i] = b[i];
        }
    }
    seen(r)
}
#[inline(always)]
pub unsafe fn _mm_shuffle_pd<const ORDER: i32>(a: __m128d, b: __m128d) -> __m128d {
    let (a, b): ([f64; 2], [f64; 2]) = (seen(a), seen(b));
    seen([a[(ORDER & 1) as usize], b[(ORDER >> 1 & 1) as usize]])
}
#[inline(always)]
pub unsafe fn _mm_blend_pd<const MASK: i32>(a: __m128d, b: __m128d) -> __m128d {
    let (a, b): ([f64; 2], [f64; 2]) = (seen(a), seen(b));
    seen([if MASK & 1 != 0 { b[0] } else { a[0] }, if MASK & 2 != 0 { b[1] } else { a[1] }])
}
#[inline(always)]
pub unsafe fn _mm_unpacklo_pd(a: __m128d, b: __m128d) -> __m128d {
    _mm_shuffle_pd::<0>(a, b)
}
#[inline(always)]
pub unsafe fn _mm_unpackhi_pd(a: __m128d, b: __m128d) -> __m128d {
    _mm_shuffle_pd::<3>(a, b)
}
#[inline(always)]
pub unsafe fn _mm_hadd_pd(a: __m128d, b: __m128d) -> __m128d {
    _mm_add_pd(_mm_unpacklo_pd(a, b), _mm_unpackhi_pd(a, b))
}
#[inline(always)]
pub unsafe fn _mm_cmpgt_pd(a: __m128d, b: __m128d) -> __m128d {
    let (a, b): ([f64; 2], [f64; 2]) = (seen(a), seen(b));
    seen([0, 1].map(|i| if a[i] > b[i] { !0u64 } else { 0 }))
}
#[inline(always)]
pub unsafe fn _mm_movemask_ps(a: __m128) -> i32 {
    let a: [u32; 4] = seen(a);
    (0..4).fold(0, |r, i| r | ((a[i] >> 31) as i32) << i)
}
#[inline(always)]
pub unsafe fn _mm_movemask_pd(a: __m128d) -> i32 {
    let a: [u64; 2] = seen(a);
    (a[0] >> 63) as i32 | ((a[1] >> 63) as i32) << 1
}
macro_rules! casts {
    ($($name:ident $from:ty => $to:ty;)*) => {$(
        #[inline(always)]
        pub unsafe fn $name(a: $from) -> $to {
            seen(a)
        }
    )*};
}
casts! {
    _mm_castsi128_ps __m128i => __m128;
    _mm_castsi128_pd __m128i => __m128d;
    _mm_castpd_si128 __m128d => __m128i;
}

// ---- without registers for several numbers

/// CRC-32C, whose polynomial is this one, seen in a mirror.
const POLYNOMIAL: u32 = 0x82F6_3B78;
static CHECKS: [u32; 256] = {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let (mut c, mut k) = (i as u32, 0);
        while k < 8 {
            c = c >> 1 ^ if c & 1 != 0 { POLYNOMIAL } else { 0 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};
#[inline(always)]
pub unsafe fn _mm_crc32_u8(check: u32, x: u8) -> u32 {
    check >> 8 ^ CHECKS[(check as u8 ^ x) as usize]
}
#[inline(always)]
pub unsafe fn _mm_crc32_u32(check: u32, x: u32) -> u32 {
    x.to_le_bytes().into_iter().fold(check, |c, b| _mm_crc32_u8(c, b))
}
#[inline(always)]
pub unsafe fn _mm_crc32_u64(check: u64, x: u64) -> u64 {
    x.to_le_bytes().into_iter().fold(check as u32, |c, b| _mm_crc32_u8(c, b)).into()
}
#[inline(always)]
pub unsafe fn _mm_prefetch<const HINT: i32>(_: *const i8) {}

mod plain {
    /// The lowest bits, so many of them.
    #[inline(always)]
    pub unsafe fn _bzhi_u32(x: u32, bits: u32) -> u32 {
        x & 1u32.checked_shl(bits & 0xff).map_or(!0, |x| x - 1)
    }
    #[inline(always)]
    pub unsafe fn _bzhi_u64(x: u64, bits: u32) -> u64 {
        x & 1u64.checked_shl(bits & 0xff).map_or(!0, |x| x - 1)
    }
    /// How many zeros there are below the lowest one.
    #[inline(always)]
    pub unsafe fn _tzcnt_u32(x: u32) -> u32 {
        x.trailing_zeros()
    }
    #[inline(always)]
    pub unsafe fn _tzcnt_u64(x: u64) -> u64 {
        x.trailing_zeros().into()
    }
    /// Without the lowest one.
    #[inline(always)]
    pub unsafe fn _blsr_u64(x: u64) -> u64 {
        x & x.wrapping_sub(1)
    }
    /// The bits that stand in the mask, side by side.
    #[inline(always)]
    pub unsafe fn _pext_u32(x: u32, mask: u32) -> u32 {
        let (mut r, mut n) = (0, 0);
        for i in 0..32 {
            if mask >> i & 1 != 0 {
                r |= (x >> i & 1) << n;
                n += 1;
            }
        }
        r
    }
    #[inline(always)]
    pub unsafe fn _addcarry_u64(carry: u8, a: u64, b: u64, sum: &mut u64) -> u8 {
        let ((x, one), more) = (a.overflowing_add(b), u64::from(carry != 0));
        let (x, two) = x.overflowing_add(more);
        *sum = x;
        u8::from(one | two)
    }
    #[inline(always)]
    pub fn _mm_pause() {
        core::hint::spin_loop();
    }
    /// What has been written until now everybody sees before anything that is written from now on.
    #[inline(always)]
    pub unsafe fn _mm_sfence() {
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}
pub use plain::*;
