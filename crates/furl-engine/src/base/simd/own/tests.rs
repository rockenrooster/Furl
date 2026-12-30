//! On x86-64 every instruction is compared with that of the processor, and on ARM64 those in NEON with what `lanes` says.
use super::*;

#[cfg(target_arch = "aarch64")]
use super::lanes as right;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64 as right;

/// Numbers that are close to where something changes are as likely as all others.
struct Some(u64);
impl Some {
    fn number(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ x >> 27).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^ x >> 31
    }
    /// 32 bytes with numbers of so many bytes.
    fn bytes(&mut self, each: usize) -> [u8; 32] {
        let mut r = [0; 32];
        let kind = self.number() % 4;
        for x in r.chunks_mut(each) {
            let edge = 1u64 << (8 * each - 1);
            let n = match (self.number() % 8, kind) {
                (0, _) => 0,
                (1, _) => edge,
                (2, _) => edge - 1,
                (3, _) => u64::MAX,
                (4, _) => self.number() % 80,
                (5, _) => edge.wrapping_sub(self.number() % 5),
                (_, 0) => r_same(kind),
                _ => self.number(),
            };
            x.copy_from_slice(&n.to_le_bytes()[..each]);
        }
        r
    }
    fn any(&mut self) -> [u8; 32] {
        let each = [1, 2, 4, 8][self.number() as usize % 4];
        self.bytes(each)
    }
    fn floats(&mut self) -> [u8; 32] {
        let mut r = [0; 32];
        for x in r.chunks_mut(4) {
            let whole = (self.number() % 41) as f32 - 20.0;
            let n = match self.number() % 10 {
                0 => 0.0,
                1 => -0.0,
                2 => whole + 0.5,
                3 => whole,
                4 => f32::from_bits(self.number() as u32),
                5 => 2_147_483_648.0 * (whole / 10.0),
                6 => f32::INFINITY.copysign(whole),
                _ => (self.number() as i32) as f32 / 65536.0,
            };
            // which bits something has that is no number is nobody's business
            x.copy_from_slice(&if n.is_nan() { 1.5 } else { n }.to_le_bytes());
        }
        r
    }
    fn doubles(&mut self) -> [u8; 32] {
        let mut r = [0; 32];
        for (x, f) in r.chunks_mut(8).zip(self.floats().chunks(4)) {
            let f = f64::from(f32::from_le_bytes(f.try_into().unwrap()));
            let n = if self.number().is_multiple_of(3) { f * 1.000_000_000_1 } else { f };
            x.copy_from_slice(&n.to_le_bytes());
        }
        r
    }
}
fn r_same(kind: u64) -> u64 {
    kind + 7
}
const ROUNDS: usize = 3000;

/// 16 or 32 bytes, or a number.
trait Shown: Sized {
    fn shown(self) -> Vec<u8> {
        unsafe { core::slice::from_raw_parts((&raw const self).cast::<u8>(), size_of::<Self>()) }.to_vec()
    }
}
impl<T: Copy> Shown for T {}

/// Without them there is nothing to compare with. Such processors are what `sse` is for, and there all other tests show whether it is right.
#[cfg(target_arch = "x86_64")]
fn has_avx2_and_bmi() -> bool {
    let has = is_x86_feature_detected!("avx2") && is_x86_feature_detected!("bmi1") && is_x86_feature_detected!("bmi2");
    if !has {
        println!("this processor has no AVX2 to compare with");
    }
    has
}

/// Numbers with a point: nothing and less than nothing are told apart, but not two that are none.
fn tell_apart(name: &str, ours: Vec<u8>, right: Vec<u8>, from: &[[u8; 32]]) {
    if ours == right {
        return;
    }
    let nan32 = |x: &[u8]| x.len() == 4 && f32::from_le_bytes(x.try_into().unwrap()).is_nan();
    let nan64 = |x: &[u8]| x.len() == 8 && f64::from_le_bytes(x.try_into().unwrap()).is_nan();
    let alike = |n: usize, nan: &dyn Fn(&[u8]) -> bool| {
        ours.chunks(n).zip(right.chunks(n)).all(|(a, b)| a == b || nan(a) && nan(b))
    };
    let is_float = name.ends_with("_ps") || name.ends_with("_ss");
    let is_double = name.ends_with("_pd") || name.ends_with("_sd");
    let good = is_float && alike(4, &nan32) || is_double && alike(8, &nan64);
    assert!(good, "{name}: {ours:?} instead of {right:?}, from {from:?}");
}

/// `name(arguments)`: v: 32 bytes with whole numbers, x: 16 bytes, f and d: with a point, n: a number.
macro_rules! compare {
    ($($name:ident $(::<$($c:literal),+>)? ($($kinds:ident)*);)*) => {{
        let mut names = Vec::new();
        $(
            compare!(@each $name [$($($c)+)?] ($($kinds)*));
            names.push(stringify!($name));
        )*
        names
    }};
    (@each $name:ident [] $kinds:tt) => { compare!(@one $name () $kinds) };
    (@each $name:ident [$($c:literal)+] $kinds:tt) => { $(compare!(@one $name (::<$c>) $kinds);)+ };
    (@one $name:ident ($($c:tt)*) ($($kind:ident)+)) => {{
        let mut some = Some(stringify!($name).bytes().fold(7, |h: u64, b| h.wrapping_mul(31) + u64::from(b)));
        for _ in 0..ROUNDS {
            let from = [$(compare!(@some $kind some)),+];
            let mut i = 0..;
            let ours = unsafe { $name $($c)* ($({ let x = from[i.next().unwrap()]; compare!(@as $kind x) }),+) };
            let mut i = 0..;
            let theirs = unsafe { right::$name $($c)* ($({ let x = from[i.next().unwrap()]; compare!(@as $kind x) }),+) };
            tell_apart(stringify!($name), ours.shown(), theirs.shown(), &from);
        }
    }};
    (@some f $some:ident) => { $some.floats() };
    (@some f4 $some:ident) => { $some.floats() };
    (@some d $some:ident) => { $some.doubles() };
    (@some d2 $some:ident) => { $some.doubles() };
    (@some $other:ident $some:ident) => { $some.any() };
    (@as n32 $x:expr) => { i32::from_le_bytes($x[..4].try_into().unwrap()) as _ };
    (@as n64 $x:expr) => { i64::from_le_bytes($x[..8].try_into().unwrap()) as _ };
    (@as nf $x:expr) => { (i32::from_le_bytes($x[..4].try_into().unwrap()) as f32) as _ };
    (@as few $x:expr) => { { let mut n = [0u8; 16]; n[0] = $x[0] % 80; n[1] = u8::from($x[1] == 0); core::mem::transmute(n) } };
    (@as bits $x:expr) => { u32::from($x[0]) % 80 };
    (@as $other:ident $x:expr) => { core::mem::transmute_copy(&$x) };
}

#[test]
fn of_sixteen_bytes() {
    let names = compare! {
        _mm_add_epi8(x x); _mm_add_epi16(x x); _mm_add_epi32(x x); _mm_add_epi64(x x);
        _mm_sub_epi8(x x); _mm_sub_epi16(x x); _mm_sub_epi32(x x);
        _mm_adds_epi8(x x); _mm_adds_epi16(x x); _mm_adds_epu8(x x); _mm_adds_epu16(x x); _mm_subs_epi16(x x); _mm_subs_epu8(x x);
        _mm_and_si128(x x); _mm_or_si128(x x); _mm_xor_si128(x x); _mm_andnot_si128(x x);
        _mm_cmpeq_epi8(x x); _mm_cmpeq_epi16(x x); _mm_cmpeq_epi32(x x);
        _mm_cmpgt_epi8(x x); _mm_cmpgt_epi16(x x); _mm_cmpgt_epi32(x x); _mm_cmpgt_epi64(x x);
        _mm_min_epu8(x x); _mm_max_epu8(x x); _mm_min_epu16(x x); _mm_max_epu16(x x); _mm_max_epi16(x x); _mm_min_epu32(x x); _mm_max_epu32(x x); _mm_max_epi32(x x);
        _mm_mulhi_epu16(x x); _mm_mulhi_epi16(x x); _mm_mullo_epi16(x x); _mm_mullo_epi32(x x); _mm_mulhrs_epi16(x x);
        _mm_avg_epu16(x x); _mm_sign_epi8(x x); _mm_abs_epi8(x); _mm_abs_epi16(x);
        _mm_slli_epi16::<0, 1, 3, 15, 16, 200>(x); _mm_slli_epi32::<0, 1, 20, 31, 32>(x); _mm_slli_epi64::<0, 32, 63, 64>(x);
        _mm_srli_epi16::<0, 1, 12, 15, 16, 200>(x); _mm_srli_epi32::<0, 1, 13, 31, 32>(x); _mm_srli_epi64::<0, 32, 47, 63, 64>(x);
        _mm_srai_epi16::<0, 1, 8, 15, 16, 200>(x); _mm_srai_epi32::<0, 1, 21, 31, 32>(x);
        _mm_sll_epi16(x few); _mm_sll_epi32(x few); _mm_sll_epi64(x few); _mm_srl_epi16(x few); _mm_srl_epi32(x few); _mm_srl_epi64(x few);
        _mm_sra_epi16(x few); _mm_sra_epi32(x few);
        _mm_alignr_epi8::<0, 1, 2, 4, 8, 15, 16, 17, 31, 32, 40>(x x);
        _mm_srli_si128::<0, 1, 2, 4, 8, 15, 16, 20>(x); _mm_slli_si128::<0, 1, 2, 4, 8, 15, 16, 20>(x);
        _mm_shuffle_epi8(x x); _mm_shuffle_epi32::<0, 1, 0x0e, 0x1b, 0x4e, 0xb1, 0xa0, 0xe4, 0xff>(x);
        _mm_blend_epi16::<0, 1, 0xf0, 0xaa, 0xff>(x x); _mm_blendv_epi8(x x x);
        _mm_unpacklo_epi8(x x); _mm_unpackhi_epi8(x x); _mm_unpacklo_epi16(x x); _mm_unpackhi_epi16(x x);
        _mm_unpacklo_epi32(x x); _mm_unpackhi_epi32(x x); _mm_unpacklo_epi64(x x); _mm_unpackhi_epi64(x x);
        _mm_packs_epi16(x x); _mm_packus_epi16(x x); _mm_packs_epi32(x x); _mm_packus_epi32(x x);
        _mm_madd_epi16(x x); _mm_maddubs_epi16(x x); _mm_mul_epu32(x x); _mm_sad_epu8(x x); _mm_hadd_epi32(x x); _mm_minpos_epu16(x);
        _mm_movemask_epi8(x); _mm_set1_epi8(n32); _mm_set1_epi16(n32); _mm_set1_epi32(n32); _mm_set1_epi64x(n64); _mm_set_epi64x(n64 n64);
        _mm_cvtsi32_si128(n32); _mm_cvtsi64_si128(n64); _mm_cvtsi128_si32(x); _mm_cvtsi128_si64(x); _mm_extract_epi64::<0, 1>(x);
        _mm_insert_epi8::<0, 7, 15>(x n32); _mm_insert_epi16::<0, 3, 7>(x n32); _mm_insert_epi32::<0, 1, 2, 3>(x n32);
        _mm_cvtepi8_epi16(x); _mm_cvtepu8_epi16(x); _mm_cvtepi16_epi32(x); _mm_cvtepu16_epi32(x);
        _mm_add_ps(f4 f4); _mm_sub_ps(f4 f4); _mm_mul_ps(f4 f4); _mm_min_ps(f4 f4); _mm_max_ps(f4 f4); _mm_and_ps(x x); _mm_andnot_ps(x x); _mm_xor_ps(x x);
        _mm_add_pd(d2 d2); _mm_sub_pd(d2 d2); _mm_mul_pd(d2 d2); _mm_div_pd(d2 d2); _mm_min_pd(d2 d2); _mm_max_pd(d2 d2); _mm_and_pd(x x); _mm_or_pd(x x);
        _mm_cvtps_epi32(f4); _mm_cvttps_epi32(f4); _mm_cvtepi32_ps(x); _mm_cvtps_pd(f4); _mm_cvtss_si32(f4); _mm_cvtsd_si32(d2); _mm_cvtss_f32(f4);
        _mm_set1_ps(nf); _mm_set_ss(nf); _mm_set1_pd(nf); _mm_set_sd(nf); _mm_setr_ps(nf nf nf nf); _mm_setr_epi32(n32 n32 n32 n32);
        _mm_add_ss(f4 f4); _mm_min_ss(f4 f4); _mm_max_ss(f4 f4); _mm_div_ss(f4 f4); _mm_movehl_ps(f4 f4);
        _mm_shuffle_ps::<0, 1, 0x88, 0x1b, 0xe4>(f4 f4); _mm_blend_ps::<0, 1, 6, 15>(f4 f4); _mm_shuffle_pd::<0, 1, 2, 3>(d2 d2); _mm_blend_pd::<0, 1, 2, 3>(d2 d2);
        _mm_unpacklo_pd(d2 d2); _mm_unpackhi_pd(d2 d2); _mm_hadd_pd(d2 d2); _mm_cmpgt_pd(d2 d2); _mm_movemask_ps(x); _mm_movemask_pd(x);
        _mm_castsi128_ps(x); _mm_castsi128_pd(x); _mm_castpd_si128(x);
        _mm_crc32_u8(n32 n32); _mm_crc32_u32(n32 n32); _mm_crc32_u64(n64 n64);
    };
    assert!(names.len() > 140, "{}", names.len());
}

/// The only one of them that came with AVX2.
#[test]
fn by_as_many_bits_as_another_says() {
    #[cfg(target_arch = "x86_64")]
    if !has_avx2_and_bmi() {
        return;
    }
    compare! { _mm_srlv_epi32(x x); };
}

#[cfg(target_arch = "x86_64")]
#[test]
fn of_thirty_two_bytes() {
    if !has_avx2_and_bmi() {
        return;
    }
    compare! {
        _mm256_add_epi8(v v); _mm256_add_epi16(v v); _mm256_add_epi32(v v); _mm256_add_epi64(v v); _mm256_sub_epi8(v v); _mm256_sub_epi16(v v); _mm256_sub_epi32(v v);
        _mm256_adds_epi8(v v); _mm256_adds_epi16(v v); _mm256_adds_epu8(v v); _mm256_adds_epu16(v v); _mm256_subs_epi16(v v);
        _mm256_and_si256(v v); _mm256_or_si256(v v); _mm256_xor_si256(v v); _mm256_andnot_si256(v v);
        _mm256_cmpeq_epi8(v v); _mm256_cmpeq_epi16(v v); _mm256_cmpeq_epi32(v v); _mm256_cmpgt_epi8(v v); _mm256_cmpgt_epi16(v v); _mm256_cmpgt_epi32(v v); _mm256_cmpgt_epi64(v v);
        _mm256_min_epu8(v v); _mm256_max_epu8(v v); _mm256_min_epu16(v v); _mm256_max_epu16(v v); _mm256_max_epi16(v v); _mm256_min_epu32(v v); _mm256_max_epu32(v v); _mm256_max_epi32(v v);
        _mm256_mulhi_epu16(v v); _mm256_mulhi_epi16(v v); _mm256_mullo_epi16(v v); _mm256_mullo_epi32(v v); _mm256_mulhrs_epi16(v v); _mm256_avg_epu16(v v); _mm256_srlv_epi32(v v);
        _mm256_madd_epi16(v v); _mm256_maddubs_epi16(v v); _mm256_mul_epu32(v v); _mm256_sad_epu8(v v); _mm256_hadd_epi32(v v); _mm256_shuffle_epi8(v v);
        _mm256_unpacklo_epi8(v v); _mm256_unpackhi_epi8(v v); _mm256_unpacklo_epi16(v v); _mm256_unpackhi_epi16(v v);
        _mm256_unpacklo_epi32(v v); _mm256_unpackhi_epi32(v v); _mm256_unpacklo_epi64(v v); _mm256_unpackhi_epi64(v v);
        _mm256_packs_epi16(v v); _mm256_packus_epi16(v v); _mm256_packs_epi32(v v); _mm256_packus_epi32(v v); _mm256_abs_epi8(v); _mm256_abs_epi16(v);
        _mm256_slli_epi16::<3, 16>(v); _mm256_slli_epi32::<8, 32>(v); _mm256_slli_epi64::<32, 64>(v); _mm256_srli_epi16::<4, 16>(v); _mm256_srli_epi32::<15, 32>(v); _mm256_srli_epi64::<47, 64>(v);
        _mm256_srai_epi16::<3, 16>(v); _mm256_srai_epi32::<7, 32>(v); _mm256_slli_si256::<2, 4, 8, 16>(v); _mm256_srli_si256::<2, 4, 8, 16>(v); _mm256_shuffle_epi32::<0x4e, 0xa0, 0xb1>(v);
        _mm256_srl_epi32(v few); _mm256_sra_epi16(v few); _mm256_alignr_epi8::<2, 15, 16, 20, 33>(v v); _mm256_blend_epi16::<0xaa, 1>(v v); _mm256_blendv_epi8(v v v);
        _mm256_set1_epi8(n32); _mm256_set1_epi16(n32); _mm256_set1_epi32(n32); _mm256_set1_epi64x(n64); _mm256_set1_ps(nf); _mm256_set1_pd(nf); _mm256_set_m128i(x x);
        _mm256_set_epi64x(n64 n64 n64 n64); _mm256_setr_epi32(n32 n32 n32 n32 n32 n32 n32 n32); _mm256_setr_pd(nf nf nf nf); _mm256_setr_ps(nf nf nf nf nf nf nf nf);
        _mm256_testz_si256(v v); _mm256_movemask_epi8(v); _mm256_movemask_ps(v); _mm256_movemask_pd(v); _mm256_cvtss_f32(f); _mm256_cvtsd_f64(d);
        _mm256_broadcastsi128_si256(x); _mm256_broadcastb_epi8(x); _mm256_broadcastw_epi16(x); _mm256_broadcastss_ps(f4); _mm256_castsi256_si128(v); _mm256_castps256_ps128(f);
        _mm256_zextsi128_si256(x); _mm256_castsi256_ps(v); _mm256_castsi256_pd(v); _mm256_castps_si256(f); _mm256_castpd_si256(d);
        _mm256_extracti128_si256::<0, 1>(v); _mm256_extractf128_ps::<0, 1>(f); _mm256_inserti128_si256::<0, 1>(v x); _mm256_insertf128_ps::<0, 1>(f f4);
        _mm256_permute2x128_si256::<0x01, 0x08, 0x20, 0x21, 0x31, 0x81, 0x13, 0x88, 0x18>(v v); _mm256_permute2f128_pd::<0x01, 0x20, 0x21, 0x31, 0x80>(d d);
        _mm256_permute4x64_epi64::<0, 0x08, 0x0d, 0x50, 0x88, 0xd8, 0xdd>(v); _mm256_permute4x64_pd::<0, 0x55, 0x93, 0xaa, 0xff>(d);
        _mm256_shuffle_pd::<0, 5, 10, 15>(d d); _mm256_permute_pd::<0, 5, 10, 15>(d); _mm256_blend_ps::<1, 0x5a>(f f); _mm256_blend_pd::<1, 12>(d d); _mm256_shuffle_ps::<0x88, 0xdd, 0x1b>(f f);
        _mm256_permutevar8x32_epi32(v v); _mm256_permutevar8x32_ps(f v);
        _mm256_cvtepi8_epi16(x); _mm256_cvtepu8_epi16(x); _mm256_cvtepi16_epi32(x); _mm256_cvtepu16_epi32(x); _mm256_cvtepu8_epi32(x);
        _mm256_add_ps(f f); _mm256_sub_ps(f f); _mm256_mul_ps(f f); _mm256_min_ps(f f); _mm256_max_ps(f f); _mm256_and_ps(v v); _mm256_andnot_ps(v v); _mm256_xor_ps(v v);
        _mm256_add_pd(d d); _mm256_sub_pd(d d); _mm256_mul_pd(d d); _mm256_div_pd(d d); _mm256_min_pd(d d); _mm256_max_pd(d d); _mm256_and_pd(v v); _mm256_or_pd(v v);
        _mm256_unpacklo_pd(d d); _mm256_unpackhi_pd(d d); _mm256_hadd_pd(d d); _mm256_cmp_pd::<30>(d d);
        _mm256_cvtps_epi32(f); _mm256_cvttps_epi32(f); _mm256_cvtepi32_ps(v); _mm256_cvtps_pd(f4);
    };
}

#[cfg(target_arch = "x86_64")]
#[test]
fn of_whole_numbers() {
    if !has_avx2_and_bmi() {
        return;
    }
    compare! {
        _bzhi_u32(n32 bits); _bzhi_u64(n64 bits); _pext_u32(n32 n32); _tzcnt_u32(n32); _tzcnt_u64(n64); _blsr_u64(n64);
    };
    let mut some = Some(5);
    for _ in 0..ROUNDS {
        let [a, b, c] = [some.any(), some.any(), some.any()].map(|x| u64::from_le_bytes(x[..8].try_into().unwrap()));
        let (mut ours, mut theirs) = (0, 0);
        let carry = (c % 2) as u8;
        #[allow(unused_unsafe)] // where ours is that of the processor
        let more = unsafe { (_addcarry_u64(carry, a, b, &mut ours), right::_addcarry_u64(carry, a, b, &mut theirs)) };
        assert!(ours == theirs && more.0 == more.1, "{a} + {b} + {carry}");
    }
}

/// Memory, and those with many numbers in a row.
#[cfg(target_arch = "x86_64")]
#[test]
fn from_memory() {
    #[repr(C, align(32))]
    struct Room([u8; 96]);
    if !has_avx2_and_bmi() {
        return;
    }
    let mut some = Some(9);
    for i in 0..300 {
        let mut room = Room([0; 96]);
        room.0.chunks_mut(32).for_each(|to| to.copy_from_slice(&some.any()));
        let (p, at) = (room.0.as_ptr(), i % 33);
        let same = |a: Vec<u8>, b: Vec<u8>| assert_eq!(a, b);
        unsafe {
            same(_mm256_load_si256(p.cast()).shown(), right::_mm256_load_si256(p.cast()).shown());
            same(_mm256_loadu_si256(p.add(at).cast()).shown(), right::_mm256_loadu_si256(p.add(at).cast()).shown());
            same(_mm256_load_ps(p.cast()).shown(), right::_mm256_load_ps(p.cast()).shown());
            same(_mm256_loadu_ps(p.add(at).cast()).shown(), right::_mm256_loadu_ps(p.add(at).cast()).shown());
            same(_mm256_load_pd(p.cast()).shown(), right::_mm256_load_pd(p.cast()).shown());
            same(_mm256_loadu_pd(p.add(at).cast()).shown(), right::_mm256_loadu_pd(p.add(at).cast()).shown());
            same(_mm_load_si128(p.cast()).shown(), right::_mm_load_si128(p.cast()).shown());
            same(_mm_loadl_epi64(p.add(at).cast()).shown(), right::_mm_loadl_epi64(p.add(at).cast()).shown());
            same(_mm_loadu_ps(p.add(at).cast()).shown(), right::_mm_loadu_ps(p.add(at).cast()).shown());
            let half: [u8; 16] = room.0[64..80].try_into().unwrap();
            let (a, b): (__m128d, right::__m128d) = (seen(half), seen(half));
            same(_mm_loadh_pd(a, p.add(at).cast()).shown(), right::_mm_loadh_pd(b, p.add(at).cast()).shown());
            same(_mm256_broadcast_ss(&*p.cast()).shown(), right::_mm256_broadcast_ss(&*p.cast()).shown());
            same(_mm256_broadcast_sd(&*p.cast()).shown(), right::_mm256_broadcast_sd(&*p.cast()).shown());

            let mut to = [Room([1; 96]), Room([1; 96])];
            let whole: [u8; 32] = room.0[..32].try_into().unwrap();
            let [x, y] = to.each_mut().map(|r| r.0.as_mut_ptr());
            _mm256_store_si256(x.cast(), seen(whole));
            right::_mm256_store_si256(y.cast(), seen(whole));
            _mm256_storeu_si256(x.add(32 + at).cast(), seen(whole));
            right::_mm256_storeu_si256(y.add(32 + at).cast(), seen(whole));
            assert!(to[0].0 == to[1].0);
            _mm256_store_ps(x.cast(), seen(whole));
            _mm256_storeu_ps(x.add(32 + at).cast(), seen(whole));
            assert!(to[0].0 == to[1].0);
            _mm256_store_pd(x.cast(), seen(whole));
            _mm256_storeu_pd(x.add(32 + at).cast(), seen(whole));
            _mm256_stream_si256(x.cast(), seen(whole));
            assert!(to[0].0 == to[1].0);
            _mm_storel_epi64(x.add(at).cast(), seen(half));
            right::_mm_storel_epi64(y.add(at).cast(), seen(half));
            _mm_storeh_pd(x.add(40 + at).cast(), a);
            right::_mm_storeh_pd(y.add(40 + at).cast(), b);
            _mm_store_si128(x.add(80).cast(), seen(half));
            right::_mm_store_si128(y.add(80).cast(), seen(half));
            _mm_stream_si128(x.add(64).cast(), seen(half));
            right::_mm_stream_si128(y.add(64).cast(), seen(half));
            assert!(to[0].0 == to[1].0);
        }
    }
    macro_rules! in_order {
        ($name:ident $t:ty: $($n:literal)*) => { unsafe { assert_eq!($name($($n as $t),*).shown(), right::$name($($n as $t),*).shown()) } };
    }
    in_order!(_mm_setr_epi8 i8: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 -100);
    in_order!(_mm_setr_epi16 i16: 1 2 3 4 5 6 7 -30000);
    in_order!(_mm256_setr_epi8 i8: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 22 23 24 25 26 27 28 29 30 31 -100);
    in_order!(_mm256_setr_epi16 i16: 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 -30000);
    unsafe {
        assert_eq!(_mm256_setzero_si256().shown(), [0; 32]);
        assert_eq!(_mm256_setzero_ps().shown(), [0; 32]);
        assert_eq!(_mm256_setzero_pd().shown(), [0; 32]);
        assert_eq!(_mm_setzero_si128().shown(), [0; 16]);
        assert_eq!(_mm_setzero_ps().shown(), [0; 16]);
    }
    const { assert!(_MM_HINT_T0 == right::_MM_HINT_T0 && _MM_HINT_T1 == right::_MM_HINT_T1) };
    const { assert!(_MM_HINT_ET0 == right::_MM_HINT_ET0 && _CMP_GT_OQ == right::_CMP_GT_OQ) };
}
