//! What predictors have in common in which many contexts have a say: what these remember, and what a sum of weights stands for.
//!
//! Every context remembers the last two bytes that came after it, and how often in a row the last one did. Twelve of them are looked up and taught
//! at once, with vectors.
//!
//! **A byte early.** Contexts are looked up in lines of a cache. Which line that is depends on all but the last byte, which chooses the place within
//! the line. So lines are known a byte before they are needed.
use crate::base::simd::*;

use crate::base::{each, load};

/// Eight are looked up with one vector, and four with another.
pub const CONTEXTS: usize = 12;
/// Not a byte of the state.
pub const NONE: u8 = 0x80;
/// Places in a line, as a power of two.
const LINE: u32 = 3;

/// Twelve numbers of 32 bits.
#[derive(Clone, Copy)]
pub struct Pair(pub __m256i, pub __m128i);
#[repr(C, align(32))]
struct Lanes<T>([T; CONTEXTS]);
impl<T> Lanes<T> {
    #[inline(always)]
    unsafe fn get(&self) -> Pair {
        let p = self.0.as_ptr().cast::<u32>();
        Pair(_mm256_load_si256(p.cast()), _mm_load_si128(p.add(8).cast()))
    }
}

/// What makes each context, and where its table lies.
pub struct Contexts {
    ways: Lanes<[u8; 4]>,
    /// All ones if the last byte belongs to it.
    last: Lanes<u32>,
    shifts: Lanes<u32>,
    bases: Lanes<u32>,
}
impl Contexts {
    /// `ways`: bytes of a state of sixteen. `sizes`: pairs of places, as a power of two; the more a context knows, the more it needs. `without`: a bit
    /// for each that does not know the last byte. All others do.
    pub const fn new(ways: [[u8; 4]; CONTEXTS], sizes: [u32; CONTEXTS], without: u32) -> Self {
        let (mut last, mut shifts, mut bases) = ([u32::MAX; CONTEXTS], [0; CONTEXTS], [0; CONTEXTS]);
        let mut k = 0;
        while k < CONTEXTS {
            if without >> k & 1 != 0 {
                last[k] = 0;
            }
            shifts[k] = 32 - (sizes[k] - LINE);
            bases[k] = if k == 0 { 0 } else { bases[k - 1] + (1 << sizes[k - 1]) };
            k += 1;
        }
        Self { ways: Lanes(ways), last: Lanes(last), shifts: Lanes(shifts), bases: Lanes(bases) }
    }
    /// Pairs of places of all of them together.
    pub const fn places(sizes: [u32; CONTEXTS]) -> usize {
        let (mut sum, mut k) = (0, 0);
        while k < CONTEXTS {
            sum += 1 << sizes[k];
            k += 1;
        }
        sum
    }
    /// The hashes of all contexts without the last byte, and their lines in the table.
    #[inline(always)]
    pub unsafe fn hash(&self, state: __m128i) -> (Pair, Pair) {
        let (ways, shifts, bases) = (self.ways.get(), self.shifts.get(), self.bases.get());
        let x = scramble(_mm256_shuffle_epi8(_mm256_broadcastsi128_si256(state), ways.0));
        let y = _mm_mullo_epi32(_mm_shuffle_epi8(state, ways.1), _mm_set1_epi32(A as i32));
        let y = _mm_mullo_epi32(_mm_xor_si128(y, _mm_srli_epi32::<15>(y)), _mm_set1_epi32(B as i32));
        const L: i32 = LINE as i32;
        let at = _mm256_add_epi32(_mm256_slli_epi32::<L>(_mm256_srlv_epi32(x, shifts.0)), bases.0);
        let more = _mm_add_epi32(_mm_slli_epi32::<L>(_mm_srlv_epi32(y, shifts.1)), bases.1);
        (Pair(x, y), Pair(at, more))
    }
}

/// Odd numbers for hashes.
pub const A: u32 = 0x9E37_79B1;
pub const B: u32 = 0xD6E8_FEB9;
/// Four bytes become a hash.
#[inline(always)]
pub unsafe fn scramble(x: __m256i) -> __m256i {
    let x = _mm256_mullo_epi32(x, _mm256_set1_epi32(A as i32));
    _mm256_mullo_epi32(_mm256_xor_si256(x, _mm256_srli_epi32::<15>(x)), _mm256_set1_epi32(B as i32))
}
#[inline(always)]
pub unsafe fn twice(x: [u8; 16]) -> __m256i {
    _mm256_broadcastsi128_si256(load(x.as_ptr()))
}
#[inline(always)]
pub unsafe fn sum(x: __m256i) -> i32 {
    let x = _mm_add_epi32(_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x));
    let x = _mm_add_epi32(x, _mm_shuffle_epi32::<0x4e>(x));
    _mm_cvtsi128_si32(_mm_add_epi32(x, _mm_shuffle_epi32::<0xb1>(x)))
}
/// The smallest of sixteen bytes, and the one that belongs to it in the lower half.
#[inline(always)]
pub unsafe fn least(keys: __m128i, bytes: __m128i) -> __m128i {
    _mm_minpos_epu16(_mm_min_epu16(_mm_unpacklo_epi8(bytes, keys), _mm_unpackhi_epi8(bytes, keys)))
}

#[repr(C, align(32))]
struct Places([u32; CONTEXTS]);

/// What the contexts of a byte have found. A place: the last byte, the one before, a mark, and how often in a row.
#[derive(Clone, Copy)]
pub struct Found {
    /// Both places of each, two contexts in either half of a vector.
    pairs: [__m256i; 3],
    /// Marks of the contexts, and at which place they are.
    marks: [__m256i; 3],
    theirs: [__m256i; 3],
    /// That place, in the lower half of each pair, or zeros.
    pub own: [__m256i; 3],
    at: Pair,
}

/// Access to the places of a table by numbers that come as a vector. The compiler must not take the vector apart: to read them from memory
/// one by one is quicker.
pub struct Table {
    places: *mut u64,
    at: Places,
}
impl Table {
    /// `places`: as many as `Contexts::places` says.
    pub fn new(places: *mut u64) -> Self {
        Self { places, at: Places([0; CONTEXTS]) }
    }
    #[inline(always)]
    unsafe fn choose(&mut self, at: &Pair) {
        let to = (&raw mut self.at).cast::<__m128i>();
        _mm256_store_si256(to.cast(), at.0);
        _mm_store_si128(to.add(2), at.1);
    }
    #[inline(always)]
    unsafe fn place(&self, k: usize) -> *mut u64 {
        self.places.add((&raw const self.at.0).cast::<u32>().add(k).read_volatile() as usize)
    }
    #[inline(always)]
    unsafe fn two(&self, k: usize) -> __m128i {
        let low = _mm_castsi128_pd(_mm_loadl_epi64(self.place(k).cast()));
        _mm_castpd_si128(_mm_loadh_pd(low, self.place(k + 1).cast()))
    }
    /// Those of contexts a, a + 1, b and b + 1.
    #[inline(always)]
    unsafe fn four(&self, a: usize, b: usize) -> __m256i {
        _mm256_inserti128_si256::<1>(_mm256_castsi128_si256(self.two(a)), self.two(b))
    }
    #[inline(always)]
    unsafe fn put(&self, v: __m256i, a: usize, b: usize) {
        let (x, y) = (_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
        _mm_storel_epi64(self.place(a).cast(), x);
        _mm_storeh_pd(self.place(a + 1).cast(), _mm_castsi128_pd(x));
        _mm_storel_epi64(self.place(b).cast(), y);
        _mm_storeh_pd(self.place(b + 1).cast(), _mm_castsi128_pd(y));
    }

    /// The lines of these contexts are going to be needed soon.
    #[inline(always)]
    pub unsafe fn fetch(&mut self, (_, lines): &(Pair, Pair)) {
        self.choose(lines);
        for k in 0..CONTEXTS {
            _mm_prefetch::<_MM_HINT_T0>(self.place(k).cast());
        }
    }

    /// What all contexts know. `last`: the last byte everywhere.
    #[inline(always)]
    pub unsafe fn look(&mut self, c: &Contexts, (hashes, lines): &(Pair, Pair), last: __m256i) -> Found {
        const MASK: i32 = (1 << LINE) - 1;
        let with = c.last.get();
        let x = _mm256_xor_si256(hashes.0, _mm256_and_si256(last, with.0));
        let y = _mm_xor_si128(hashes.1, _mm_and_si128(_mm256_castsi256_si128(last), with.1));
        let at = Pair(
            _mm256_add_epi32(lines.0, _mm256_and_si256(x, _mm256_set1_epi32(MASK))),
            _mm_add_epi32(lines.1, _mm_and_si128(y, _mm_set1_epi32(MASK))),
        );
        self.choose(&at);
        // the second byte of each hash, for both places of a context
        const O: u8 = NONE;
        let first = twice([O, O, 1, O, O, O, 1, O, O, O, 5, O, O, O, 5, O]);
        let second = twice([O, O, 9, O, O, O, 9, O, O, O, 13, O, O, O, 13, O]);
        let y = _mm256_permute4x64_epi64::<0b01_01_00_00>(_mm256_castsi128_si256(y));
        let marks = [_mm256_shuffle_epi8(x, first), _mm256_shuffle_epi8(x, second), _mm256_shuffle_epi8(y, first)];
        let pairs = [self.four(0, 4), self.four(2, 6), self.four(8, 10)];
        let of_mark = twice([2, 2, 2, 2, 6, 6, 6, 6, 10, 10, 10, 10, 14, 14, 14, 14]);
        let theirs = each([0, 1, 2], |k: usize| _mm256_shuffle_epi8(_mm256_cmpeq_epi8(pairs[k], marks[k]), of_mark));
        let own = each([0, 1, 2], |k: usize| {
            let x = _mm256_and_si256(pairs[k], theirs[k]);
            _mm256_or_si256(x, _mm256_srli_epi64::<32>(x))
        });
        Found { pairs, marks, theirs, own, at }
    }

    /// Everybody remembers what has come. `quiet`: contexts that are not known get no place. `limit`: from which count on it does not grow.
    #[inline(always)]
    pub unsafe fn learn(&mut self, f: &Found, came: __m256i, quiet: __m256i, limit: __m256i) {
        self.choose(&f.at);
        let one = _mm256_set1_epi32(1 << 24);
        let any = _mm256_set1_epi32((1 << 24) - 1);
        let byte = _mm256_set1_epi32(0xff);
        let came = _mm256_and_si256(came, byte);
        // of two that are alike the first one goes
        let tie = _mm256_setr_epi32(1, 0, 1, 0, 1, 0, 1, 0);
        for (k, a, b) in [(0, 0, 4), (1, 2, 6), (2, 8, 10)] {
            let (pairs, own) = (f.pairs[k], _mm256_shuffle_epi32::<0xa0>(f.own[k]));
            let known = _mm256_cmpgt_epi32(own, any);
            let last = _mm256_and_si256(own, byte);
            let same = _mm256_and_si256(_mm256_cmpeq_epi32(last, came), known);
            let again = _mm256_add_epi32(own, _mm256_and_si256(_mm256_cmpgt_epi32(limit, own), one));
            let bytes = _mm256_or_si256(came, _mm256_slli_epi32::<8>(last));
            let new = _mm256_or_si256(bytes, _mm256_or_si256(f.marks[k], one));
            let now = _mm256_blendv_epi8(new, again, same);
            // who is not known takes the place that has seen less, and the other one comes nearer to being next
            let count = _mm256_srli_epi32::<24>(pairs);
            let weaker = _mm256_cmpgt_epi32(_mm256_add_epi32(_mm256_shuffle_epi32::<0xb1>(count), tie), count);
            let to = _mm256_blendv_epi8(_mm256_andnot_si256(quiet, weaker), f.theirs[k], known);
            let strong = _mm256_cmpgt_epi32(pairs, _mm256_or_si256(one, any));
            let ages = _mm256_andnot_si256(_mm256_or_si256(known, quiet), strong);
            let aged = _mm256_sub_epi32(pairs, _mm256_and_si256(ages, one));
            self.put(_mm256_blendv_epi8(aged, now, to), a, b);
        }
    }
}

/// What all contexts remember side by side: sixteen times the last byte, then the one before it, and how often in a row the last one came. First contexts
/// 0 to 3, 8 and 9 and the first two numbers of `more`, then contexts 4 to 7, 10 and 11 and the other two. `more` are places as well.
#[inline(always)]
pub unsafe fn side_by_side(own: &[__m256i; 3], more: [u32; 4]) -> (__m256i, __m128i) {
    let of_kind = twice([0, 4, 8, 12, 1, 5, 9, 13, 2, 6, 10, 14, 3, 7, 11, 15]);
    let two = |a, b| {
        let x = _mm256_shuffle_ps::<0x88>(_mm256_castsi256_ps(a), _mm256_castsi256_ps(b));
        _mm256_shuffle_epi8(_mm256_castps_si256(x), of_kind)
    };
    let more = each(more, |x| u64::from(x) as i64);
    let (x, y) = (two(own[0], own[1]), two(own[2], _mm256_set_epi64x(more[3], more[2], more[1], more[0])));
    let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_unpacklo_epi32(x, y));
    let counts = _mm256_permute4x64_epi64::<0b00_00_11_01>(_mm256_unpackhi_epi32(x, y));
    (bytes, _mm256_castsi256_si128(counts))
}

// ---- what a sum of weights stands for

/// 2^64 times e^(-1/256) and e^(-1/128).
const E_256: u64 = 18_374_827_034_086_858_296;
const E_128: u64 = 18_303_190_372_430_456_779;
/// Steps of `chance` for a logit are 2^7.
const CHANCE_BITS: u32 = 7;
const CHANCES: usize = 2048;
/// Neither side of a question gets less than this of 32768, see `cdf::Collector`.
const LEAST: u32 = 17;
/// Probability of yes in 1/32768 for each logit. Made with integers, when the program is compiled: both directions have to agree to the last bit on
/// every machine, and exponentials of the usual kind do not.
static CHANCE: [u16; CHANCES] = {
    const ONE: u128 = 1 << 64;
    let mut t = [0; CHANCES];
    // both halves are made from the middle outwards
    let (mut e, mut k) = (E_256, 0);
    while k < CHANCES / 2 {
        let (sum, low) = (ONE + e as u128, (e as u128) << 15);
        let (yes, no) = (((ONE << 15) / sum) as u32, (low / sum) as u32);
        t[CHANCES / 2 + k] = if yes > 32768 - LEAST { 32768 - LEAST } else { yes } as u16;
        t[CHANCES / 2 - 1 - k] = if no < LEAST { LEAST } else { no } as u16;
        e = ((e as u128 * E_128 as u128) >> 64) as u64;
        k += 1;
    }
    t
};
/// How probable yes is for a sum of weights with 16 bits behind the point.
#[inline(always)]
pub fn chance(sum: i32) -> i32 {
    const MIDDLE: i32 = CHANCES as i32 / 2;
    let at = (sum >> (16 - CHANCE_BITS)).clamp(-MIDDLE, MIDDLE - 1) + MIDDLE;
    i32::from(unsafe { *CHANCE.get_unchecked(at as usize) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chances_are_what_they_stand_for() {
        for (i, &c) in CHANCE.iter().enumerate() {
            let logit = (i as f64 - 1023.5) / f64::from(1 << CHANCE_BITS);
            let p = (32768.0 / (1.0 + (-logit).exp())).clamp(17.0, 32751.0);
            assert!((f64::from(c) - p).abs() <= 1.0, "{i}: {c} instead of {p}");
        }
    }
}
