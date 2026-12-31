//! What is known about a byte before it comes, and how it is coded with that. Written once for both directions.
//!
//! Twelve contexts remember the last two bytes that came after them, and how often in a row the last one did. So does the last byte alone, and two earlier
//! places where the same bytes stand go on with a byte each. Whoever has seen a byte most often in a row makes the guess, and what all of
//! them say of it is weighed. If it is likely enough, the first question is whether that is it. That settles half of all bytes.
//!
//! All others are decided bit by bit. Eight contexts have a row of fifteen numbers for each half of a byte, one for every bit that can come next: how likely it is,
//! as a logarithm. These are weighed together with what the remembered bytes say of the bit, those that still fit.
//!
//! **Rows** are logarithms of the odds, in sixteenths, a byte each. A number that is far from zero has seen the same again and again, so what comes as expected
//! moves it little, and a surprise much. So nobody has to count how often it has learned.
//!
//! **Weights** come from three sets that are added up, chosen by what stands before and by how far one has got. All three learn from the same error.
//!
//! All of it is whole numbers. What a table remembers may be older than it could be, all that counts is that both directions do it in the same order.
use crate::base::simd::*;

use super::tables::TABLES;
use super::{MAX_BLOCK, STRETCH, USUAL};
use crate::base::{Buffer, Plain, each, load, store, unlikely};
use crate::codec::cdf::{PROB_BITS, PROB_ONE};
use crate::codec::contexts::{
    A, B, CONTEXTS, Contexts, NONE, Table, chance, least, scramble, side_by_side, sum, twice,
};
use crate::codec::segments::{HIGH, Io, SEGMENT};

// The state that contexts are made of, sixteen bytes. The ones before the last: 2 to 5 back, and 8 back.
const B2: u8 = 0;
const B3: u8 = 1;
const B4: u8 = 2;
const B5: u8 = 3;
const B8: u8 = 4;
/// What stands above in the record before, above the next one, and in the record before that.
const UP: u8 = 5;
const UP_NEXT: u8 = 6;
const UP2: u8 = 7;
/// Where in the record, and where in four bytes.
const COLUMN: u8 = 8;
const FOUR: u8 = 9;
/// The upper halves of the bytes 2 and 3 back.
const HIGHS: u8 = 10;
/// The last one. Those that remember bytes add it by themselves.
const LAST: u8 = 11;
/// What the match goes on with.
const EXPECTED: u8 = 12;

/// Contexts that remember bytes.
#[rustfmt::skip]
const WAYS: [[u8; 4]; CONTEXTS] = [
    [B2, B3, NONE, NONE],
    [B2, B3, B4, NONE],
    [B2, B3, NONE, NONE], // these without the last one
    [B4, B8, FOUR, NONE],
    [UP, UP_NEXT, NONE, NONE],
    [B2, B8, NONE, NONE],
    [HIGHS, COLUMN, NONE, NONE],
    [EXPECTED, B2, NONE, NONE],
    [B3, B4, B5, NONE], // and these
    [B4, B5, NONE, NONE],
    [UP, UP2, NONE, NONE],
    [EXPECTED, NONE, NONE, NONE],
];
const WITHOUT_LAST: u32 = 1 << 2 | 1 << 3 | 1 << 8 | 1 << 10 | 1 << 11;
/// How many pairs of places each context has, and how many pairs of rows those with rows, as powers of two. The larger, the better they remember. But when all processors
/// are busy with blocks of their own, only small ones fit into their caches, and then they are twice as quick.
const SIZES: [(u32, u32); super::SIZES] = [(13, 12), (14, 13), (15, 14)];
static KNOWING: [Contexts; super::SIZES] = {
    const fn of(size: usize) -> Contexts {
        Contexts::new(WAYS, [SIZES[size].0; CONTEXTS], WITHOUT_LAST)
    }
    [of(0), of(1), of(2)]
};

/// Contexts with rows.
const ROWS: usize = 8;
#[repr(C, align(32))]
struct Ways([[u8; 4]; ROWS]);
static WAYS_OF_ROWS: Ways = Ways([
    [NONE; 4],
    [LAST, NONE, NONE, NONE],
    [LAST, B2, NONE, NONE],
    [B2, B3, NONE, NONE],
    [EXPECTED, UP, NONE, NONE],
    [LAST, B3, NONE, NONE],
    [B2, B4, NONE, NONE],
    [B8, FOUR, NONE, NONE],
]);

/// What somebody says for a byte that came so often in a row, in sixteenths of a logit.
const OPINION: [u8; 16] = [0, 20, 28, 36, 40, 43, 45, 49, 51, 54, 55, 56, 57, 58, 60, 74];
/// The same for the byte that came before that.
const SECOND: i8 = 16;
/// How far a number of a row goes towards the bit that has come, by its upper four bits seen from there: from 0 to 7, then from -8 to -1.
const STEPS: [u8; 16] = [15, 4, 2, 1, 1, 1, 1, 1, 94, 71, 50, 41, 35, 26, 21, 12];
/// From this probability on it is worth asking, in 32768ths.
const ASK: i32 = 25400;
/// An answer that was more likely than that teaches nobody anything, and from the second one on it gives no context a new place.
const EASY: i32 = 32276;
const CLEAR: i32 = 30474;
/// What a whole error moves weights by, for bits and for answers.
const RATE_OF_BITS: i32 = 19000;
const RATE_OF_ANSWERS: i32 = 22000;
/// From this length on one question stands for `STRIDE` bytes of a match.
const LONG: u32 = 64;
const STRIDE: usize = 16;

/// Two vectors of weights: of the eight rows and of what is always there, and of all that remembers a byte. 1 is 2^14.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Set([[i16; 16]; 2]);
/// By the match: ruled out, none, and three lengths.
const CLASSES: usize = 5;
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Opinions([i16; 16]);

/// A line of the cache.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Line([u64; 8]);
unsafe impl Plain for Line {}

/// Everything that learns, but for what contexts remember.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Learned {
    /// Weights for bits: by the class of the match and the bits so far, by the last byte, and by the one before it.
    by_bits: [Set; CLASSES * 256],
    by_last: [Set; 256 * 8],
    by_second: [Set; 256 * 8],
    /// For answers: by the match and how many agree, by the guess, and by the last byte.
    by_match: [Opinions; 256],
    by_guess: [Opinions; 256],
    after_last: [Opinions; 256],
    /// Where contexts of five bytes came last: position, and nine bits of a hash.
    heads: [u32; 1 << 16],
    /// The last two bytes after each byte, and how often the last one came in a row.
    after: [u32; 256],
    /// Whether long matches go on.
    runs: [i32; 16],
}
unsafe impl Plain for Learned {}
/// All that a block needs.
#[derive(Default)]
pub struct Memory {
    learned: Buffer<Learned>,
    places: Buffer<Line>,
    /// Two rows that a context can have, each with a mark in the first place.
    rows: Buffer<Line>,
}
impl Memory {
    /// It knows nothing any more. `size`: see `SIZES`.
    pub fn forget(&mut self, size: usize) {
        let (places, rows) = SIZES[size];
        self.places.resize((CONTEXTS << places) / 8);
        self.places.fill_with_zeros();
        self.rows.resize((ROWS << rows) / 2);
        self.rows.fill_with_zeros();
        self.learned.resize(1);
        self.learned.fill_with_zeros();
        let m = &mut self.learned[0];
        let mut set = [[0; 16], [2458; 16]];
        set[0][..ROWS].fill(2458);
        m.by_bits.fill(Set(set));
        m.by_match.fill(Opinions([2621; 16]));
        m.runs.fill(30000 << 4);
    }
}

/// What comes before a byte.
struct State {
    bytes: u64,
    period: usize,
    column: usize,
}
impl State {
    #[inline(always)]
    fn add(&mut self, c: u8) {
        self.column = if self.column + 1 >= self.period { 0 } else { self.column + 1 };
        self.bytes = self.bytes << 8 | u64::from(c);
    }
    /// All that is known of the byte at i + 1 before the one at i, but for that. `expected`: what the match goes on with.
    #[inline(always)]
    unsafe fn vec(&self, text: *const u8, i: usize, expected: u8) -> __m128i {
        let above = (i + 1).wrapping_sub(self.period);
        let mut up = 0;
        // what lies before the block belongs to others
        if i + 1 >= 2 * self.period {
            // in records of two bytes the one above the next is this one, which nobody knows yet
            let known = if self.period == 2 { 0xff } else { 0xffff };
            let two = u32::from(load::<u16>(text.add(above))) & known;
            up = two | u32::from(*text.add(above - self.period)) << 16;
        }
        let b = self.bytes;
        let highs = _pext_u32(b as u32, 0xf0f0);
        let low = b & 0xffff_ffff | (b >> 48 & 255) << 32 | u64::from(up) << 40;
        let high = u64::from(self.column as u32 & 255 | (i as u32 & 3) << 8 | highs << 16) | u64::from(expected) << 32;
        _mm_set_epi64x(high as i64, low as i64)
    }
}

/// Where the rows of each context lie.
#[derive(Clone, Copy)]
struct Shelves {
    shift: __m128i,
    mask: __m256i,
    begins: __m256i,
}
impl Shelves {
    #[inline(always)]
    unsafe fn new(bits: u32) -> Self {
        let l = 32 << bits;
        Self {
            shift: _mm_cvtsi32_si128(27 - bits as i32),
            mask: _mm256_set1_epi32(l - 32),
            begins: _mm256_mullo_epi32(_mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7), _mm256_set1_epi32(l)),
        }
    }
    /// The place of a pair of rows for each context, in bytes, and what mark it has.
    #[inline(always)]
    unsafe fn find(&self, hashes: __m256i) -> (__m256i, __m256i) {
        let line = _mm256_and_si256(_mm256_srl_epi32(hashes, self.shift), self.mask);
        (_mm256_add_epi32(line, self.begins), _mm256_and_si256(_mm256_srli_epi32::<4>(hashes), _mm256_set1_epi32(255)))
    }
}
/// These rows are going to be needed soon.
#[inline(always)]
unsafe fn fetch(rows: *const u8, line: __m256i) {
    let mut at = core::mem::MaybeUninit::<__m256i>::uninit();
    at.write(line);
    for j in 0..ROWS {
        // the compiler must not take the vector apart
        _mm_prefetch::<_MM_HINT_T0>(rows.add(at.as_ptr().cast::<u32>().add(j).read_volatile() as usize).cast());
    }
}
/// Numbers of 32 bits as numbers of 16.
#[inline(always)]
unsafe fn narrow(x: __m256i) -> __m128i {
    _mm_packus_epi32(_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x))
}
#[inline(always)]
unsafe fn both(x: &[i8; 16]) -> __m256i {
    _mm256_broadcastsi128_si256(load(x.as_ptr().cast()))
}
/// The sum of three sets.
#[inline(always)]
unsafe fn add(sets: &[*mut __m256i; 3], k: usize) -> __m256i {
    let x = _mm256_adds_epi16(_mm256_load_si256(sets[0].add(k)), _mm256_load_si256(sets[1].add(k)));
    _mm256_adds_epi16(x, _mm256_load_si256(sets[2].add(k)))
}
/// All three learn. `error`: how wrong it was, times the rate.
#[inline(always)]
unsafe fn teach(sets: &[*mut __m256i; 3], k: usize, x: __m256i, error: __m256i) {
    let d = _mm256_mulhrs_epi16(x, error);
    for set in sets {
        _mm256_store_si256(set.add(k), _mm256_adds_epi16(d, _mm256_load_si256(set.add(k))));
    }
}
#[inline(always)]
unsafe fn error(yes: bool, p: i32, rate: i32) -> __m256i {
    _mm256_broadcastw_epi16(_mm_cvtsi32_si128(((i32::from(yes) << 15) - p) * rate >> 15))
}

/// Codes or restores n bytes. False when the input is damaged or there is no room for the output. `periods`: of every `STRETCH` bytes. `size`: what `forget` was told.
///
/// # Safety
/// The text has n bytes, and `SLACK` more can be read behind it.
pub unsafe fn run<I: Io>(io: &mut I, m: &mut Memory, size: usize, text: *mut u8, n: usize, periods: &[u8]) -> bool {
    debug_assert!(n <= MAX_BLOCK && periods.len() == n.div_ceil(STRETCH));
    let t = &TABLES;
    let zero = _mm_setzero_si128();
    let opinion: __m128i = load(OPINION.as_ptr());
    let second = _mm_set1_epi8(SECOND);
    // Of two that have seen a byte equally often the first one of these is believed: the matches, then contexts that know much.
    let order: __m128i = {
        const ORDER: [u8; 16] = [250, 249, 248, 247, 252, 253, 240, 254, 246, 251, 245, 244, 243, 242, 241, 255];
        load(ORDER.as_ptr())
    };
    let contexts = &KNOWING[size];
    let shelves = Shelves::new(SIZES[size].1);
    let mut table = Table::new(m.places.as_mut_ptr().cast());
    let rows = m.rows.as_mut_ptr().cast::<u8>();
    let m = &mut m.learned[0];
    let (heads, after) = (m.heads.as_mut_ptr(), m.after.as_mut_ptr());
    let by_match = m.by_match.as_mut_ptr().cast::<__m256i>();
    let by_guess = m.by_guess.as_mut_ptr().cast::<__m256i>();
    let after_last = m.after_last.as_mut_ptr().cast::<__m256i>();

    let mut s = State { bytes: 0, period: USUAL.into(), column: 1 };
    // the match: where it goes on, how long it has been, and when to ask the next time whether it stays
    let (mut from, mut length, mut wait) = (0usize, 0u32, 0usize);
    // a match that was wrong is followed for a while, as often only a name or a number is another one: where it goes on, and how far it is trusted
    let (mut old, mut trust) = (0usize, 0u32);
    let (mut symbols, mut turn) = (0usize, 0usize);
    let mut state = zero;
    let mut hashes = contexts.hash(state);
    let mut found = table.look(contexts, &hashes, _mm256_setzero_si256());
    let (mut head, mut last) = (0u32, 0usize);
    let mut i = 0usize;
    while i < n {
        if unlikely(symbols >= SEGMENT) {
            symbols = 0;
            if !io.next_segment(i) {
                return false;
            }
        }
        if I::DECODES && unlikely(io.exhausted()) {
            return false;
        }
        if unlikely(i >= turn) {
            s.period = usize::from(periods[i / STRETCH]);
            s.column = if s.column >= s.period { 0 } else { s.column };
            turn = (i / STRETCH + 1) * STRETCH;
        }

        // ---- where the same came before
        const PLACE: u32 = MAX_BLOCK as u32 - 1;
        let h = head ^ (last as u32).wrapping_mul(A);
        let place = heads.add((head >> 20 << 4 | h >> 28) as usize);
        let mark = h << 5 & !PLACE;
        if length == 0 {
            let then = *place;
            if then & !PLACE == mark && then & PLACE >= 32 && i >= 32 {
                let at = (then & PLACE) as usize;
                let (a, b): (__m256i, __m256i) = (load(text.add(i - 32)), load(text.add(at - 32)));
                let same = (!(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32)).leading_zeros();
                if same >= 5 {
                    (from, length) = (at, same);
                }
            }
        }
        *place = i as u32 | mark;
        let short = length.min(255) as usize;

        // ---- in a long match: do the next bytes all come from there?
        if length >= LONG && i >= wait && i + STRIDE <= n && from + STRIDE <= i {
            let run = m.runs.as_mut_ptr().add(usize::from(t.length[short]));
            let p = (*run >> 4).clamp(32, 32736);
            let known = !I::DECODES && load::<u128>(text.add(i)) == load::<u128>(text.add(from));
            let yes = io.is_so(p as u32, known);
            symbols += 1;
            *run += (i32::from(yes) << 19) - *run >> 5;
            if yes {
                if I::DECODES {
                    store(text.add(i), load::<u128>(text.add(from)));
                }
                for k in 0..STRIDE - 1 {
                    s.add(*text.add(i + k));
                }
                i += STRIDE - 1;
                from += STRIDE;
                length += STRIDE as u32;
                head = (s.bytes as u32).wrapping_mul(A);
                head = (head ^ head >> 15).wrapping_mul(B);
                state = s.vec(text, i, if from < i { *text.add(from) } else { 0 });
                hashes = contexts.hash(state);
                let c = *text.add(i);
                found = table.look(contexts, &hashes, _mm256_set1_epi8(c as i8));
                s.add(c);
                last = c.into();
                trust = 0;
                i += 1;
                continue;
            }
            wait = i + STRIDE;
        }

        // ---- what is remembered, side by side: contexts, the match, the last byte alone, and the match that goes on
        let expected = if length != 0 { *text.add(from) } else { 0 };
        let matched = if length != 0 { u32::from(expected) | u32::from(t.length[short]) << 24 } else { 0 };
        let again = if trust != 0 { u32::from(*text.add(old)) | (3 + trust / 4) << 24 } else { 0 };
        let one = *after.add(last);
        let (bytes, counts) = side_by_side(&found.own, [matched, one, again, 0]);
        let (firsts, seconds) = (_mm256_castsi256_si128(bytes), _mm256_extracti128_si256::<1>(bytes));
        let says = _mm_shuffle_epi8(opinion, counts);
        let best = least(_mm_sub_epi8(order, _mm_slli_epi16::<4>(counts)), firsts);
        let guess = (_mm_cvtsi128_si32(best) & 255) as usize;
        let mut came = _mm256_broadcastb_epi8(best);
        let guesses = _mm256_castsi256_si128(came);

        // what they say of the guess
        let known = if I::DECODES { 0 } else { usize::from(*text.add(i)) };
        let agree = _mm_cmpeq_epi8(firsts, guesses);
        let before = _mm_cmpeq_epi8(seconds, guesses);
        let less = _mm_min_epu8(says, second);
        let against = _mm_sub_epi8(zero, _mm_blendv_epi8(says, less, before));
        let x = _mm_blendv_epi8(against, says, agree);
        // the last one says the same always
        let x = _mm256_slli_epi16::<3>(_mm256_cvtepi8_epi16(_mm_or_si128(x, _mm_setr_epi32(0, 0, 0, 16 << 24))));
        let friends = _mm_movemask_epi8(_mm_andnot_si128(_mm_cmpeq_epi8(says, zero), agree)).count_ones() as usize;
        let class = usize::from(t.of_question[short]) * 16 + friends.min(15);
        let own = [by_match.add(class), by_guess.add(guess), after_last.add(last)];
        // weights have 14 bits behind the point, and opinions 7
        let p = chance(sum(_mm256_madd_epi16(x, add(&own, 0))) >> 5);

        // ---- the rows of this byte are fetched, in case that they are needed, and for the next one all that does not depend on this one
        let mine = _mm_insert_epi8::<{ LAST as i32 }>(state, last as i32);
        let ways = _mm256_load_si256(WAYS_OF_ROWS.0.as_ptr().cast());
        let of_rows = scramble(_mm256_shuffle_epi8(_mm256_broadcastsi128_si256(mine), ways));
        fetch(rows, shelves.find(of_rows).0);
        head = (s.bytes as u32).wrapping_mul(A);
        head = (head ^ head >> 15).wrapping_mul(B);
        _mm_prefetch::<_MM_HINT_T0>(heads.add((head >> 20 << 4) as usize).cast());
        let next = if length != 0 && from + 1 < i { *text.add(from + 1) } else { 0 };
        state = s.vec(text, i, next);
        hashes = contexts.hash(state);
        table.fetch(&hashes);

        // ---- is it that one?
        let asked = p >= ASK;
        let mut c = guess;
        let mut hit = false;
        if asked {
            symbols += 1;
            hit = io.is_so(p as u32, known == guess);
        }
        if !hit {
            // ---- then half by half
            symbols += 2;
            // Whoever has been wrong already says nothing, and then it is the turn of what came before.
            let less = _mm_andnot_si128(_mm_cmpeq_epi8(firsts, seconds), less);
            let (off, less) = if asked { (agree, _mm_andnot_si128(before, less)) } else { (zero, less) };
            let two = Two {
                bytes: [_mm_blendv_epi8(firsts, seconds, off), seconds],
                worth: [_mm_blendv_epi8(says, less, off), _mm_andnot_si128(off, less)],
                rows,
                shelves,
                hashes: of_rows,
                guess,
                last,
                second: (s.bytes >> 8 & 255) as usize,
                not: if asked { guess } else { 256 },
                expected: if length != 0 && !(asked && usize::from(expected) == guess) { expected.into() } else { 256 },
                class: 2 + usize::from(t.of_bits[short]),
            };
            c = two.code(io, m, known);
            came = _mm256_set1_epi8(c as i8);
        }

        // ---- everybody learns
        let right = c == guess;
        if !(right && p > EASY) {
            teach(&own, 0, x, error(right, p, RATE_OF_ANSWERS));
            let quiet = _mm256_set1_epi32(-i32::from(right && p > CLEAR));
            table.learn(&found, came, quiet, _mm256_set1_epi32(15 << 24));
        }
        if I::DECODES {
            *text.add(i) = c as u8;
        }
        found = table.look(contexts, &hashes, came);
        *after.add(last) = if one & 255 == c as u32 && one != 0 {
            one + (u32::from(one < 15 << 24) << 24)
        } else {
            one << 8 & 0xff00 | c as u32 | 1 << 24
        };
        let as_before = usize::from(*text.add(old)) == c;
        trust = if as_before { trust + u32::from(trust.wrapping_sub(1) < 31) } else { trust.saturating_sub(8) };
        old += 1;
        let goes_on = length != 0 && usize::from(expected) == c;
        if !goes_on && length >= 8 {
            (old, trust) = (from + 1, 12);
        }
        from += 1;
        length = if goes_on { length + 1 } else { 0 };
        s.add(c as u8);
        last = c;
        i += 1;
    }
    true
}

/// A byte that nobody was sure of, or that is not the guess.
struct Two {
    /// What everybody remembers, and what came before that ...
    bytes: [__m128i; 2],
    /// ... and what they say for it, in sixteenths of a logit. The second one only counts where the first one does not fit any more.
    worth: [__m128i; 2],
    rows: *mut u8,
    shelves: Shelves,
    /// Of the contexts with rows.
    hashes: __m256i,
    guess: usize,
    last: usize,
    second: usize,
    /// What it cannot be, or 256.
    not: usize,
    /// What the match goes on with, or 256, and which weights it has then.
    expected: usize,
    class: usize,
}
impl Two {
    /// The hashes for the second half, after this first one.
    #[inline(always)]
    unsafe fn hashes_after(&self, high: usize) -> __m256i {
        let salt = _mm256_set1_epi32(TABLES.salt[high]);
        _mm256_mullo_epi32(_mm256_xor_si256(self.hashes, salt), _mm256_set1_epi32(B as i32))
    }
    #[inline(always)]
    unsafe fn code<I: Io>(&self, io: &mut I, m: &mut Learned, known: usize) -> usize {
        // often enough the first half of the guess is right
        fetch(self.rows, self.shelves.find(self.hashes_after(self.guess >> 4)).0);
        let (low4, high4) = (_mm_set1_epi8(15), _mm_set1_epi8(0xf0u8 as i8));
        let [mut a, mut b] = each(self.bytes, |x| _mm_and_si128(_mm_srli_epi16::<4>(x), low4));
        let [mut for_a, mut for_b] = self.worth;
        let (mut line, mut marks) = self.shelves.find(self.hashes);
        // one, and the bits so far
        let mut c = 1usize;
        for half in 0..2usize {
            let high = c & 15;
            if half == 1 {
                // whoever has expected another first half is out
                let same = |x| _mm_cmpeq_epi8(_mm_and_si128(x, high4), _mm_set1_epi8((high << 4) as i8));
                for_a = _mm_and_si128(for_a, same(self.bytes[0]));
                for_b = _mm_and_si128(for_b, same(self.bytes[1]));
                [a, b] = each(self.bytes, |x| _mm_and_si128(x, low4));
                (line, marks) = self.shelves.find(self.hashes_after(high));
            }
            let rows = Rows::find(self.rows, line, marks);
            // eight numbers for each node, one from every row
            let nodes = rows.turned();
            let nodes = nodes.as_ptr().cast::<u8>();
            let fits = |x: usize| if half == 0 { x < 256 } else { x >> 4 == high };
            let class = if fits(self.not) {
                1
            } else if fits(self.expected) {
                self.class
            } else {
                0
            };
            let by_bits = m.by_bits.as_mut_ptr().add(class * 256);
            let by_last = m.by_last.as_mut_ptr().add(self.last * 8 + half * 4);
            let by_second = m.by_second.as_mut_ptr().add(self.second * 8 + half * 4);
            let always = _mm256_setr_epi16(0, 0, 0, 0, 0, 0, 0, 0, 128, 0, 0, 0, 0, 0, 0, 0);
            let bits = if half == 0 { known >> 4 } else { known & 15 };
            let (mut point, mut begin, mut size) = (io.point(HIGH + half), 0u32, PROB_ONE);
            let mut node = 1usize;
            for d in 0..4usize {
                // what still fits says something of the next bit
                let signs: __m128i = load(TABLES.signs[d].as_ptr().cast());
                let x = _mm_sign_epi8(for_a, _mm_shuffle_epi8(signs, a));
                let y = _mm_sign_epi8(for_b, _mm_shuffle_epi8(signs, b));
                let x = _mm_or_si128(x, _mm_and_si128(y, _mm_cmpeq_epi8(x, _mm_setzero_si128())));
                let of_bytes = _mm256_slli_epi16::<3>(_mm256_cvtepi8_epi16(x));
                let of_rows = _mm_slli_epi16::<3>(_mm_cvtepi8_epi16(_mm_loadl_epi64(nodes.add(8 * node).cast())));
                let of_rows = _mm256_inserti128_si256::<0>(always, of_rows);
                let sets = each([by_bits.add(c), by_last.add(d), by_second.add(d)], |x| x.cast::<__m256i>());
                let z = _mm256_madd_epi16(of_rows, add(&sets, 0));
                let p = chance(sum(_mm256_add_epi32(z, _mm256_madd_epi16(of_bytes, add(&sets, 1)))) >> 5);
                // A one has the first part. Neither is smaller than what the bits after it may need.
                let one = (16 >> d) + ((size - (32 >> d)) * p as u32 >> PROB_BITS);
                let bit = if I::DECODES { point < one } else { bits >> (3 - d) & 1 != 0 };
                let if_zero = one & u32::from(bit).wrapping_sub(1);
                point = point.wrapping_sub(if_zero);
                begin += if_zero;
                size = if bit { one } else { size - one };
                let error = error(bit, p, RATE_OF_BITS);
                teach(&sets, 0, of_rows, error);
                teach(&sets, 1, of_bytes, error);
                let gone: __m128i = load(TABLES.gone[d][usize::from(bit)].as_ptr().cast());
                (a, b) = (_mm_xor_si128(a, gone), _mm_xor_si128(b, gone));
                (c, node) = (c * 2 + usize::from(bit), node * 2 + usize::from(bit));
            }
            io.part(HIGH + half, begin, size);
            rows.learn(node & 15);
        }
        c & 255
    }
}

/// The rows of eight contexts for one half of a byte.
struct Rows {
    base: *mut u8,
    /// Where each lies.
    at: [u32; ROWS],
    /// Those of contexts 0 and 4, 1 and 5, 2 and 6, 3 and 7.
    rows: [__m256i; 4],
}
impl Rows {
    #[inline(always)]
    unsafe fn at(&self, j: usize) -> *mut u8 {
        // the compiler must not take the vector apart that this comes from
        self.base.add(self.at.as_ptr().add(j).read_volatile() as usize)
    }
    /// Of the two that a context can have the one with its mark. Who has none gets the weaker one, and begins with nothing.
    #[inline(always)]
    unsafe fn find(base: *mut u8, line: __m256i, marks: __m256i) -> Self {
        let mut r = Self { base, at: [0; ROWS], rows: [_mm256_setzero_si256(); 4] };
        store(r.at.as_mut_ptr().cast(), line);
        let (mut x, mut y) = (_mm_setzero_si128(), _mm_setzero_si128());
        // the mark and the first number of both
        macro_rules! begins {
            ($($j:literal)*) => { $(
                let p = r.at($j).cast::<u16>();
                x = _mm_insert_epi16::<$j>(x, i32::from(*p));
                y = _mm_insert_epi16::<$j>(y, i32::from(*p.add(8)));
            )* };
        }
        begins!(0 1 2 3 4 5 6 7);
        let marks = narrow(marks);
        let is_theirs = |x| _mm_cmpeq_epi16(_mm_and_si128(x, _mm_set1_epi16(255)), marks);
        let strength = |x| _mm_abs_epi16(_mm_srai_epi16::<8>(x));
        let (first, other) = (is_theirs(x), is_theirs(y));
        let weaker = _mm_cmpgt_epi16(strength(x), strength(y));
        let take_other = _mm256_cvtepi16_epi32(_mm_andnot_si128(first, _mm_or_si128(other, weaker)));
        let line = _mm256_add_epi32(line, _mm256_and_si256(take_other, _mm256_set1_epi32(16)));
        store(r.at.as_mut_ptr().cast(), line);
        let there = _mm_or_si128(first, other);
        let there = _mm256_broadcastsi128_si256(_mm_packs_epi16(there, there));
        let marks = _mm256_broadcastsi128_si256(_mm_packus_epi16(marks, marks));
        const O: i8 = NONE as i8;
        for j in 0..4 {
            let (low, high) = (_mm_load_si128(r.at(j).cast()), _mm_load_si128(r.at(j + 4).cast()));
            let (k, l) = (j as i8, j as i8 + 4);
            let of_both = _mm256_set_m128i(_mm_set1_epi8(l), _mm_set1_epi8(k));
            #[rustfmt::skip]
            let of_first = _mm256_setr_epi8(
                k, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O,
                l, O, O, O, O, O, O, O, O, O, O, O, O, O, O, O,
            );
            let known = _mm256_and_si256(_mm256_set_m128i(high, low), _mm256_shuffle_epi8(there, of_both));
            r.rows[j] = _mm256_or_si256(known, _mm256_shuffle_epi8(marks, of_first));
        }
        r
    }
    /// Node by node instead of row by row.
    #[inline(always)]
    unsafe fn turned(&self) -> [__m256i; 4] {
        let [a, b, c, d] = self.rows;
        let (x, y) = (_mm256_unpacklo_epi8(a, c), _mm256_unpackhi_epi8(a, c));
        let (z, w) = (_mm256_unpacklo_epi8(b, d), _mm256_unpackhi_epi8(b, d));
        let order = _mm256_setr_epi32(0, 4, 1, 5, 2, 6, 3, 7);
        let all = [
            _mm256_unpacklo_epi8(x, z),
            _mm256_unpackhi_epi8(x, z),
            _mm256_unpacklo_epi8(y, w),
            _mm256_unpackhi_epi8(y, w),
        ];
        each(all, |x| _mm256_permutevar8x32_epi32(x, order))
    }
    /// The numbers on the way to this half go towards the bits that came.
    #[inline(always)]
    unsafe fn learn(&self, half: usize) {
        let (path, way) = (both(&TABLES.path[half]), both(&TABLES.way[half]));
        for (j, r) in self.rows.into_iter().enumerate() {
            // seen from the bit that came, everything goes up
            let u = _mm256_xor_si256(r, way);
            let class = _mm256_and_si256(_mm256_srli_epi16::<4>(u), _mm256_set1_epi8(15));
            let step = _mm256_and_si256(_mm256_shuffle_epi8(twice(STEPS), class), path);
            let r = _mm256_xor_si256(_mm256_adds_epi8(u, step), way);
            _mm_store_si128(self.at(j).cast(), _mm256_castsi256_si128(r));
            _mm_store_si128(self.at(j + 4).cast(), _mm256_extracti128_si256::<1>(r));
        }
    }
}
