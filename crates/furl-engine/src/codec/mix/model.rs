//! What is known about a byte before it comes, and how it is coded with that. Written once for both directions.
//!
//! Every context remembers the last two bytes that came after it, and how often in a row the last one did. The byte that some context has seen
//! most often in a row is the guess, and the first question is whether that is right. What all contexts say of the guess is weighed with numbers
//! that learn from every answer. Three of four bytes need nothing else.
//!
//! All others come in two halves of four bits. Tables that only learn from such bytes have logarithms of the probabilities of all
//! sixteen values of a half. They are added up with weights, what contexts remember gets something on top, and that makes the probabilities the
//! half is coded with.
//!
//! **A byte early.** Contexts are looked up in lines of a cache. Which line that is depends on all but the last byte, which chooses the place within
//! the line. So lines are known a byte before they are needed, and as soon as there is a guess for this byte the contexts of the next one
//! are looked up with it. If the guess was wrong, that is done once more.
//!
//! What a table remembers may be older than it could be: a context that comes twice in a row is looked up before it has learned the first time.
//! All that counts is that both directions do it in the same order.
use crate::base::simd::*;

use super::MAX_BLOCK;
use super::tables::{EVEN, STEADY, TABLES, Tables, WORDS};
use crate::base::{Buffer, Plain, each, load, store, unlikely};
use crate::codec::cdf::PROB_ONE;
use crate::codec::contexts::{CONTEXTS, Contexts, NONE, Table, chance, least, side_by_side, sum, twice};
use crate::codec::segments::{HIGH, Io, LOW, SEGMENT};

/// Tables for halves whose place needs no hash, and those that do.
const NEAR: usize = 6;
const FAR: usize = 2;

/// Bytes of the state (see `State::vec`) that make each context, together with the last byte.
#[rustfmt::skip]
const WAYS: [[u8; 4]; CONTEXTS] = [
    [0, 1, 2, 3], // four more bytes
    [0, 1, NONE, NONE],
    [0, 1, 2, NONE],
    [0, NONE, NONE, NONE],
    [5, 6, NONE, NONE], // what stands above, and the column
    [NONE, NONE, 14, 15], // the shape of the line
    [NONE, 9, 10, 11], // the word or the gap
    [4, 5, NONE, NONE], // what stands above here and above the next one
    [6, NONE, 14, 15],
    [4, 5, 14, 15],
    [0, NONE, 12, 13], // the word before
    [0, 6, NONE, NONE],
];
/// Pairs of places of each context, as a power of two. The more it knows, the more it needs.
const SIZES: [u32; CONTEXTS] = [15, 14, 15, 13, 13, 13, 13, 13, 13, 13, 13, 13];
static KNOWING: Contexts = Contexts::new(WAYS, SIZES, 0);
/// Lines of tables for halves, as a power of two.
const LINES: u32 = 14;
/// Logarithms for all values of a half, each a byte.
type Slot = [u8; 16];
/// Three slots, who has them, and three contexts that have come only once with what came then. That is how most of them stay.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Line {
    slots: [Slot; 3],
    /// Mark of the context, and how often it has learned in the lower five bits.
    owners: [u16; 3],
    /// Mark, and the value that came.
    once: [u16; 3],
    /// Whoever looks for a context finds this if there is no other: the place in `Tables::once` for nothing.
    nobody: u16,
    _room: u16,
}
const MARK: u16 = 0xffe0;
const NOTHING: u16 = 16;
/// For contexts of which there are few: a slot for the first half, and one for the second half after each value of the first.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct Node {
    slots: [Slot; 17],
    counts: [u8; 48],
}
const COUNTS: usize = 17 * 16;

/// Bytes of a set of weights: sixteen numbers for each of three opinions on the guess.
pub const SET: usize = 3 * 32;
/// The last byte came most recently, the guess before it, or neither.
type Set = [Numbers; 3];
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Numbers([i16; 16]);
/// Sets are chosen by two classes of sixteen each, twice.
const SETS: usize = 512;
/// 64 stands for a weight of one in the upper byte.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
struct Weights([i16; NEAR + FAR]);

/// Everything that learns.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Memory {
    /// Two places for each context that hashes to it: last byte, the one before, mark, and how often in a row.
    places: [u64; Contexts::places(SIZES)],
    lines: [Line; 1 << LINES],
    nodes: [Node; 1 + (NEAR - 1) * 256],
    /// Where contexts of five bytes came last: position, and ten bits of a hash.
    heads: [u32; 1 << 16],
    sets: [Set; SETS],
    /// What else decides on an answer: the last byte, the guess, and which contexts agree with it.
    by_last: [i32; 256],
    by_guess: [i32; 256],
    by_friends: [i32; 1 << 14],
    /// Whether long matches go on.
    runs: [i32; 16],
    /// For the tables of halves, by the classes of the last two bytes.
    weights: [[Weights; 2]; 256],
    /// What bytes are worth that a context remembers, for either half: the last ones, and those before them.
    bonus: [[Numbers; 2]; 2],
    /// Corrections of logarithms by the last byte, and by its class and the first half.
    fixes: [Numbers; 512],
    /// The last two bytes after each byte, and how often the last one came in a row.
    after: [u32; 256],
}
unsafe impl Plain for Memory {}
impl Memory {
    /// One that knows nothing yet.
    pub fn new(room: &mut Buffer<Self>) -> &mut Self {
        const { assert!(size_of::<Self>() < 3200 << 10) };
        room.resize(1);
        room.fill_with_zeros();
        let m = &mut room[0];
        let even = [EVEN; 16];
        m.lines.fill(Line { slots: [even; 3], owners: [0; 3], once: [0; 3], nobody: NOTHING, _room: 0 });
        m.nodes.fill(Node { slots: [even; 17], counts: [0; 48] });
        m.sets[..SETS / 2].fill([1500, -200, -1500].map(|x| Numbers([x; 16])));
        m.runs.fill(3 << 16);
        m.weights.fill([Weights([2458; NEAR + FAR]); 2]);
        m.bonus.fill([Numbers([6554; 16]); 2]);
        m
    }
}

// How quickly the numbers learn: in the beginning more than later on.
const fn rate(from: i64, to: i64, half: i64, done: usize) -> i32 {
    (to + (from - to) * half / (half + done as i64)) as i32
}
/// Answers with a probability above that change nothing, and those above the other give no context a place.
const EASY: i32 = 32276;
const CLEAR: i32 = 30474;
/// From this length on one question stands for `STRIDE` bytes of a match.
const LONG: u32 = 64;
const STRIDE: usize = 16;

/// What comes before a byte.
#[derive(Clone, Copy, Default)]
struct State {
    bytes: u64,
    /// Hashes of the word or gap so far, of the word before, and of the kinds of bytes in the line.
    token: u32,
    word: u32,
    shape: u32,
    kind: u8,
    /// Where the line begins, and how long the one above is.
    line: usize,
    above: usize,
    /// Which of the two bytes above are known.
    seen: u32,
}
impl State {
    #[inline(always)]
    unsafe fn add(&mut self, t: &Tables, c: usize, next: usize) {
        let kind = *t.kind.get_unchecked(c);
        let was_word = self.kind.wrapping_sub(1) < WORDS;
        let goes_on = (kind <= WORDS) == was_word;
        self.word = if !goes_on && was_word { self.token } else { self.word };
        let token = if goes_on { self.token } else { 0 };
        self.token = token.wrapping_add(c as u32 + 1).wrapping_mul(0x9E37_79B1);
        let shape = self.shape.wrapping_add(u32::from(kind) + 1).wrapping_mul(0xD6E8_FEB9);
        self.shape = if kind == self.kind { self.shape } else { shape };
        self.kind = kind;
        self.bytes = self.bytes << 8 | c as u64;
        if unlikely(c == usize::from(b'\n')) {
            self.above = next - self.line;
            self.line = next;
            self.seen = if self.above > 1 { 0xffff } else { 0xff };
            (self.shape, self.kind) = (0, 0);
        }
    }
    /// The last four bytes, two from above, the column and nothing, the word or gap, and two bytes each of the word before and the shape.
    #[inline(always)]
    unsafe fn vec(&self, text: *const u8, i: usize) -> __m128i {
        let above = u32::from(load::<u16>(text.add(i - self.above))) & self.seen;
        let column = (i - self.line) as u32 & 0xff;
        let hashes = self.shape & 0xffff_0000 | self.word >> 16;
        _mm_set_epi64x(
            (u64::from(hashes) << 32 | u64::from(self.token)) as i64,
            (u64::from(above | column << 16) << 32 | self.bytes & 0xffff_ffff) as i64,
        )
    }
}

/// Codes or restores text[0, stop) of n bytes. False when the input is damaged or there is no room for the output.
///
/// # Safety
/// The text has n bytes, and `SLACK` more can be read behind it.
pub unsafe fn run<I: Io>(io: &mut I, m: &mut Memory, text: *mut u8, n: usize, stop: usize) -> bool {
    debug_assert!(n <= MAX_BLOCK && stop <= n);
    let t = &TABLES;
    let zero = _mm256_setzero_si256();
    let mut table = Table::new(m.places.as_mut_ptr());
    let (sets, after, heads) = (m.sets.as_mut_ptr(), m.after.as_mut_ptr(), m.heads.as_mut_ptr());
    let set_at = |half: usize, at: usize| sets.add(half * SETS / 2).cast::<u8>().add(at).cast::<__m256i>();
    // By count: what a context says for its guess. By how much it counts when bytes are chosen: often in a row, then the order of contexts.
    let opinion: __m128i = load([0, 29, 32, 35, 38, 41, 46, 50, 55, 63, 72, 85, 97, 107, 116, 125].as_ptr());
    let order: __m128i = {
        const ORDER: [u8; 16] = [240, 241, 242, 243, 244, 245, 246, 247, 248, 249, 250, 251, 252, 253, 254, 255];
        load(ORDER.as_ptr())
    };

    let mut s = State::default();
    // the match: where it goes on, how long it has been, whether nobody has looked at that yet, and when to ask the next time whether it stays
    let (mut from, mut length, mut fresh, mut wait) = (0usize, 0u32, false, 0usize);
    // how much the numbers for answers learn, those that one looks up and those in vectors, and those for halves
    let (mut slowly, mut quickly, mut halves) = (0, 0, 0);
    let (mut literals, mut symbols) = (0usize, 0usize);
    let mut hashes = KNOWING.hash(_mm_setzero_si128());
    let mut found = table.look(&KNOWING, &hashes, zero);
    let mut head = 0u32;
    let mut row = 0usize;
    let mut i = 0usize;
    while i < stop {
        if unlikely(symbols >= SEGMENT) {
            symbols = 0;
            if !io.next_segment(i) {
                return false;
            }
        }
        if I::DECODES && unlikely(io.exhausted()) {
            return false;
        }
        if i & 255 == 0 {
            slowly = rate(3932, 1180, 20_000, i);
            quickly = slowly * 8 / 5;
        }

        // ---- in a long match: do the next bytes all come from there?
        let short = length.min(255) as usize;
        if length >= LONG && i >= wait && i + STRIDE <= n && from + STRIDE <= i {
            let sum = m.runs.as_mut_ptr().add(usize::from(t.length[short]));
            let p = chance(*sum);
            let known = !I::DECODES && load::<u128>(text.add(i)) == load::<u128>(text.add(from));
            let yes = io.is_so(p as u32, known);
            symbols += 1;
            *sum += ((i32::from(yes) << 15) - p) * 1300 >> 15;
            if yes {
                if I::DECODES {
                    store(text.add(i), load::<u128>(text.add(from)));
                }
                for k in 1..STRIDE {
                    s.add(t, usize::from(*text.add(i + k - 1)), i + k);
                }
                i += STRIDE - 1;
                hashes = KNOWING.hash(s.vec(text, i));
                head = _mm_cvtsi128_si32(_mm256_castsi256_si128(hashes.0.0)) as u32;
                row = usize::from(t.row[(s.bytes & 255) as usize]);
                let c = *text.add(i);
                i += 1;
                s.add(t, usize::from(c), i);
                found = table.look(&KNOWING, &hashes, _mm256_set1_epi8(c as i8));
                from += STRIDE;
                length += STRIDE as u32;
                continue;
            }
            wait = i + STRIDE;
        }

        // ---- what is known
        let last = (s.bytes & 255) as usize;
        let one = *after.add(last);
        hashes = KNOWING.hash(s.vec(text, i));
        if fresh {
            fresh = false;
            let (a, b): (__m256i, __m256i) = (load(text.add(i - 32)), load(text.add(from - 32)));
            let same = (!(_mm256_movemask_epi8(_mm256_cmpeq_epi8(a, b)) as u32)).leading_zeros();
            length = if length != 0 && same >= 5 { same } else { 0 };
        }
        if length < 20 {
            const PLACE: u32 = MAX_BLOCK as u32 - 1;
            let h = head ^ (last as u32).wrapping_mul(0x9E37_79B1);
            let place = heads.add((head >> 20 << 4 | h >> 28) as usize);
            let mark = h << 5 & !PLACE;
            let then = *place;
            // its length is looked at when it has been there for a byte
            if length == 0 && then & !PLACE == mark && then & PLACE >= 32 && i >= 32 {
                from = (then & PLACE) as usize;
                length = 1;
                fresh = true;
            }
            *place = i as u32 & PLACE | mark;
        }
        head = _mm_cvtsi128_si32(_mm256_castsi256_si128(hashes.0.0)) as u32;
        _mm_prefetch::<_MM_HINT_T0>(heads.add((head >> 20 << 4) as usize).cast());
        let short = length.min(255) as usize;
        let matched = if length != 0 { u32::from(*text.add(from)) | u32::from(t.length[short]) << 24 } else { 0 };
        // Side by side: what is remembered, and how often it came in a row. Contexts 0 to 3, 8 and 9, the match, the last byte alone, and
        // then contexts 4 to 7, 10 and 11.
        let (bytes, counts) = side_by_side(&found.own, [matched, one, 0, 0]);
        let firsts = _mm256_castsi256_si128(bytes);
        // the byte that has come most often in a row
        let keys = _mm_sub_epi8(order, _mm_slli_epi16::<4>(counts));
        let best = least(keys, firsts);
        let guess = (_mm_cvtsi128_si32(best) & 255) as usize;
        let mut came = _mm256_broadcastb_epi8(best);
        let now = found;
        found = table.look(&KNOWING, &hashes, came);

        // ---- is it that one?
        let known = if I::DECODES { 0 } else { usize::from(*text.add(i)) };
        let same = _mm256_cmpeq_epi8(bytes, came);
        let friends = _mm256_castsi256_si128(same);
        let (yes, before) = (_mm256_cvtepi8_epi16(friends), _mm256_cvtepi8_epi16(_mm256_extracti128_si256::<1>(same)));
        let x = _mm256_cvtepu8_epi16(_mm_shuffle_epi8(opinion, counts));
        let own = [
            set_at(0, usize::from(t.row[last]) + usize::from(t.place[guess])),
            set_at(1, row + usize::from(t.length_place[short])),
        ];
        row = usize::from(t.row[last]);
        let weights = |k: usize| _mm256_adds_epi16(_mm256_load_si256(own[0].add(k)), _mm256_load_si256(own[1].add(k)));
        let w = _mm256_blendv_epi8(_mm256_blendv_epi8(weights(2), weights(1), before), weights(0), yes);
        let friends_are = _mm_movemask_epi8(friends) as usize & 0x3f7f;
        let others = [
            m.by_last.as_mut_ptr().add(last),
            m.by_guess.as_mut_ptr().add(guess),
            m.by_friends.as_mut_ptr().add(friends_are),
        ];
        let mut z = sum(_mm256_madd_epi16(w, x)) >> 4;
        for x in others {
            z = z.wrapping_add(*x);
        }
        let p = chance(z);
        let right = io.is_so(p as u32, known == guess);
        symbols += 1;
        let mut c = guess;
        if !(right && p > EASY) {
            let error = (i32::from(right) << 15) - p;
            let step = error * slowly >> 15;
            for x in others {
                *x = (*x).wrapping_add(step);
            }
            let step = _mm256_set1_epi16((error * quickly >> 15) as i16);
            let d = _mm256_mulhrs_epi16(_mm256_slli_epi16::<8>(x), step);
            let rest = _mm256_andnot_si256(yes, d);
            let d = [_mm256_and_si256(d, yes), _mm256_and_si256(rest, before), _mm256_andnot_si256(before, rest)];
            for k in 0..3 {
                for set in own {
                    _mm256_store_si256(set.add(k), _mm256_adds_epi16(_mm256_load_si256(set.add(k)), d[k]));
                }
            }
            if !right {
                // ---- then in two halves
                if literals % 64 == 0 {
                    halves = rate(16384, 4096, 10_000, literals);
                }
                literals += 1;
                symbols += 2;
                // the byte that has come most often in a row but for the guess
                let next = _mm_cvtsi128_si32(least(_mm_or_si128(keys, friends), firsts)) as u32 & 0xffff;
                let next = if next < 240 << 8 { (next & 255) as usize } else { 0 };
                let x = Literal { before: s.bytes, guess, next, bytes, guesses: came, counts, rate: halves };
                c = x.code(io, m, t, known);
                came = _mm256_set1_epi8(c as i8);
                found = table.look(&KNOWING, &hashes, came);
            }
            // whoever has not been needed to know it gets no new place
            let quiet = _mm256_set1_epi32(t.flat[usize::from(right && p > CLEAR)] as i32);
            table.learn(&now, came, quiet, _mm256_set1_epi32(t.limit[i & 255] as i32));
        }
        if I::DECODES {
            *text.add(i) = c as u8;
        }

        // ---- what is known then
        length = if length != 0 && usize::from(*text.add(from)) == c { length + 1 } else { 0 };
        from += 1;
        *after.add(last) = if one & 255 == c as u32 && one != 0 {
            one + (u32::from(one < 15 << 24) << 24)
        } else {
            one << 8 & 0xff00 | c as u32 | 1 << 24
        };
        i += 1;
        s.add(t, c, i);
    }
    true
}

/// A byte that is not the guess.
struct Literal {
    before: u64,
    guess: usize,
    /// What comes next to the guess.
    next: usize,
    /// All that contexts remember, the guess everywhere, and how often in a row it came for each of them.
    bytes: __m256i,
    guesses: __m256i,
    counts: __m128i,
    rate: i32,
}
impl Literal {
    #[inline(always)]
    unsafe fn code<I: Io>(&self, io: &mut I, m: &mut Memory, t: &Tables, known: usize) -> usize {
        let byte = |k: usize| (self.before >> (8 * k) & 255) as usize;
        // Contexts of two and of three bytes. The lines of each lie side by side, and are fetched before anybody knows which it is going to be.
        let hashes = [
            (self.before & 0xffff).wrapping_mul(0x9E37_79B9_7F4A_7C15),
            (self.before & 0xff_ffff).wrapping_mul(0xD6E8_FEB8_6659_FD93),
        ];
        let lines = m.lines.as_mut_ptr();
        let at = each(hashes, |h| (h >> (64 - LINES)) as usize);
        let marks = each(hashes, |h| (h >> 32) as u16 & MARK);
        for l in at {
            for k in 0..4 {
                _mm_prefetch::<_MM_HINT_T0>(lines.add(l ^ k).cast());
            }
        }
        let classes = usize::from(*t.class.get_unchecked(byte(0))) << 4 | usize::from(*t.class.get_unchecked(byte(1)));
        let nodes = [0, 1 + byte(0), 257 + self.guess, 513 + classes, 769 + self.next, 1025 + byte(2)];
        let nodes = each(nodes, |x| m.nodes.as_mut_ptr().add(x).cast::<u8>());

        // Bytes that may still be it. Whoever knows none has a zero, and those that it cannot be are left out.
        let zero = _mm256_setzero_si256();
        let out = _mm256_or_si256(_mm256_cmpeq_epi8(self.bytes, self.guesses), _mm256_cmpeq_epi8(self.bytes, zero));
        let worth: __m128i = load(WORTH.as_ptr());
        let worth = _mm256_broadcastsi128_si256(_mm_shuffle_epi8(worth, self.counts));
        let worth = _mm256_andnot_si256(out, worth);
        let out = _mm256_cmpeq_epi8(worth, zero);
        let worth = [_mm256_unpacklo_epi8(worth, zero), _mm256_unpackhi_epi8(worth, zero)];
        let half = _mm256_set1_epi8(15);

        let weights = m.weights.as_mut_ptr().add(classes).cast::<__m128i>();
        let (bonus, fixes) = (m.bonus.as_mut_ptr().cast::<[__m256i; 2]>(), m.fixes.as_mut_ptr().cast::<__m256i>());
        let names = _mm256_or_si256(out, _mm256_and_si256(_mm256_srli_epi16::<4>(self.bytes), half));
        let first = Half {
            nodes,
            k: 0,
            lines: each(at, |l| lines.add(l)),
            marks,
            weights,
            bonus,
            fix: fixes.add(byte(0)),
            worth,
            names,
            not: 16,
            rate: self.rate,
        };
        let a = first.code::<I, HIGH>(io, t, known >> 4);

        let high = _mm256_and_si256(self.bytes, _mm256_set1_epi8(0xf0u8 as i8));
        let same = _mm256_cmpeq_epi8(high, _mm256_set1_epi8((a << 4) as i8));
        let out = _mm256_or_si256(out, _mm256_andnot_si256(same, _mm256_set1_epi8(-1)));
        let salt = (a as u16 + 1) * 0x0d60;
        let second = Half {
            k: 1 + a,
            lines: each(at, |l| lines.add(l ^ ((a + 1) * 5 >> 2 & 3))),
            marks: each(marks, |x| (x ^ salt) & MARK),
            weights: weights.add(1),
            bonus: bonus.add(1),
            fix: fixes.add(256 + (classes & 0xf0 | a)),
            names: _mm256_or_si256(out, _mm256_and_si256(self.bytes, half)),
            not: if self.guess >> 4 == a { self.guess & 15 } else { 16 },
            ..first
        };
        a << 4 | second.code::<I, LOW>(io, t, known & 15)
    }
}
/// What a byte that a context remembers is worth, by how often it came in a row.
static WORTH: [u8; 16] = [0, 64, 80, 96, 112, 128, 136, 144, 152, 164, 176, 188, 200, 212, 224, 240];

/// Half of a byte, and everything that has a say in it.
struct Half {
    nodes: [*mut u8; NEAR],
    /// Which slot of a node.
    k: usize,
    lines: [*mut Line; FAR],
    marks: [u16; FAR],
    weights: *mut __m128i,
    bonus: *mut [__m256i; 2],
    fix: *mut __m256i,
    /// Of the bytes that contexts remember what they are worth, and the half they have, with the top bit where there is none.
    worth: [__m256i; 2],
    names: __m256i,
    /// What it cannot be, or 16.
    not: usize,
    rate: i32,
}
/// Where a context that needs a hash has its logarithms.
#[derive(Clone, Copy)]
struct Place {
    from: *const u8,
    /// Slot of the line; from 3 on it has only come once, and 6 is for nobody.
    k: usize,
    count: usize,
}
impl Half {
    #[inline(always)]
    unsafe fn find(&self, j: usize, t: &Tables) -> Place {
        let line = self.lines[j];
        let who: __m128i = load((&raw const (*line).owners).cast());
        const M: i16 = MARK as i16;
        let part = _mm_setr_epi16(M, M, M, M, M, M, 0, 0);
        let differs = _mm_and_si128(_mm_xor_si128(who, _mm_set1_epi16(self.marks[j] as i16)), part);
        let same = _mm_cmpeq_epi16(differs, _mm_setzero_si128());
        let k = _tzcnt_u32(_mm_movemask_epi8(same) as u32) as usize >> 1;
        let more = usize::from(*(&raw const (*line).owners).cast::<u16>().add(k) & !MARK);
        let once = t.once.as_ptr().add(more).cast();
        Place {
            from: if k < 3 { line.cast::<u8>().add(16 * k) } else { once },
            k,
            count: if k < 3 { more } else { usize::from(k < 6) },
        }
    }

    #[inline(always)]
    unsafe fn code<I: Io, const STATE: usize>(&self, io: &mut I, t: &Tables, known: usize) -> usize {
        // A weighted sum of logarithms, two tables at a time
        let places: [Place; FAR] = [self.find(0, t), self.find(1, t)];
        let slots = each(self.nodes, |p| p.add(16 * self.k));
        let mut v = [_mm_setzero_si128(); NEAR + FAR];
        for j in 0..NEAR + FAR {
            v[j] = load(if j < NEAR { slots[j] } else { places[j - NEAR].from });
        }
        let weights = _mm_load_si128(self.weights);
        let w = _mm_srai_epi16::<8>(weights);
        let w = _mm_packs_epi16(w, w);
        let pair = |j: usize, w: __m128i| {
            let low = _mm256_castsi128_si256(_mm_unpacklo_epi8(v[j], v[j + 1]));
            let both = _mm256_inserti128_si256::<1>(low, _mm_unpackhi_epi8(v[j], v[j + 1]));
            _mm256_maddubs_epi16(both, _mm256_broadcastw_epi16(w))
        };
        let x = _mm256_adds_epi16(pair(0, w), pair(2, _mm_srli_si128::<2>(w)));
        let y = _mm256_adds_epi16(pair(4, _mm_srli_si128::<4>(w)), pair(6, _mm_srli_si128::<6>(w)));
        let fix = _mm256_load_si256(self.fix);
        // in 256ths of a bit from here on
        let mut z = _mm256_srai_epi16::<2>(_mm256_adds_epi16(x, y));
        z = _mm256_add_epi16(z, _mm256_srai_epi16::<3>(fix));

        // Bytes that contexts remember get something on top, all that have the same half at once
        let zero = _mm256_setzero_si256();
        let only = |s: usize| _mm256_load_si256(t.only.as_ptr().add(s).cast());
        let [low, high] = *self.bonus;
        let top = _mm256_packus_epi16(_mm256_mulhi_epi16(low, self.worth[0]), _mm256_mulhi_epi16(high, self.worth[1]));
        let top = _mm256_andnot_si256(_mm256_cmpgt_epi8(zero, self.names), top);
        let mut list = core::mem::MaybeUninit::<[u8; 32]>::uninit();
        store(list.as_mut_ptr().cast(), self.names);
        let mut left = !_mm256_movemask_epi8(self.names) as u32;
        while left != 0 {
            let name = *list.as_ptr().cast::<u8>().add(_tzcnt_u32(left) as usize);
            let same = _mm256_cmpeq_epi8(self.names, _mm256_set1_epi8(name as i8));
            left &= !_mm256_movemask_epi8(same) as u32;
            let x = _mm256_sad_epu8(_mm256_and_si256(top, same), zero);
            let x = _mm_add_epi64(_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x));
            let x = _mm_slli_epi16::<4>(_mm_add_epi64(x, _mm_unpackhi_epi64(x, x)));
            let x = _mm256_and_si256(only(usize::from(name & 15)), _mm256_broadcastw_epi16(x));
            z = _mm256_adds_epi16(z, x);
        }
        if STATE == LOW {
            z = _mm256_blendv_epi8(z, _mm256_set1_epi16(-32000), only(self.not));
        }

        let share = shares(z);
        let s = io.half::<STATE>(sums(share), known);

        // ---- everybody learns
        let right = _mm256_and_si256(only(s), _mm256_set1_epi16(ALL as i16));
        let error = _mm256_sub_epi16(right, share);
        // 1.4427 / 40, as these are logarithms
        let step = _mm256_mulhrs_epi16(error, _mm256_set1_epi16(73));
        _mm256_store_si256(self.fix, _mm256_add_epi16(fix, step));
        let g = |j: usize| _mm256_madd_epi16(error, _mm256_cvtepu8_epi16(v[j]));
        let four = |j: usize| {
            let x = _mm256_hadd_epi32(_mm256_hadd_epi32(g(j), g(j + 1)), _mm256_hadd_epi32(g(j + 2), g(j + 3)));
            let x = _mm_add_epi32(_mm256_castsi256_si128(x), _mm256_extracti128_si256::<1>(x));
            let x = _mm_mullo_epi32(_mm_srai_epi32::<6>(x), _mm_set1_epi32(self.rate));
            _mm_srai_epi32::<21>(_mm_add_epi32(x, _mm_set1_epi32(1 << 20)))
        };
        _mm_store_si128(self.weights, _mm_adds_epi16(weights, _mm_packs_epi32(four(0), four(4))));

        // of each byte the error of the half that it has
        let apart = twice([0, 2, 4, 6, 8, 10, 12, 14, 1, 3, 5, 7, 9, 11, 13, 15]);
        let e = _mm256_shuffle_epi8(error, apart);
        let x = _mm256_shuffle_epi8(_mm256_permute4x64_epi64::<0b10_00_10_00>(e), self.names);
        let y = _mm256_shuffle_epi8(_mm256_permute4x64_epi64::<0b11_01_11_01>(e), self.names);
        let learn = |bonus: __m256i, error: __m256i, worth: __m256i| {
            let step = _mm256_mulhrs_epi16(error, _mm256_add_epi16(worth, worth));
            _mm256_max_epi16(_mm256_adds_epi16(bonus, step), zero)
        };
        *self.bonus = [
            learn(low, _mm256_unpacklo_epi8(x, y), self.worth[0]),
            learn(high, _mm256_unpackhi_epi8(x, y), self.worth[1]),
        ];

        let learn = |v: __m128i, count: usize, to: *mut u8| {
            let old = usize::from(*to.add(s));
            store(to, _mm_subs_epu8(v, _mm_load_si128(t.less.as_ptr().add(count).cast())));
            *to.add(s) = *t.more.as_ptr().cast::<u8>().add(count << 8 | old);
        };
        for j in 0..NEAR {
            let count = self.nodes[j].add(COUNTS + self.k);
            let n = usize::from(*count);
            learn(v[j], n, slots[j]);
            *count = (n + usize::from(n < STEADY)) as u8;
        }
        for j in 0..FAR {
            let (line, Place { k, count, .. }) = (&mut *self.lines[j], places[j]);
            let (mark, v) = (self.marks[j], v[NEAR + j]);
            if k < 3 {
                learn(v, count, line.slots.as_mut_ptr().add(k).cast());
                // both contexts may have the same slot, so what counts is how often it has learned by now
                let owner = line.owners.as_mut_ptr().add(k);
                *owner += u16::from(usize::from(*owner & !MARK) < STEADY);
            } else if k == 6 {
                // for the first time only a mark and what it was
                line.once = [mark | s as u16, line.once[0], line.once[1]];
            } else {
                // for the second time a slot, that of whoever has learned least, and the others come nearer to being next
                let n = each(line.owners, |x| x & !MARK);
                let to = if n[0] <= n[1] && n[0] <= n[2] {
                    0
                } else if n[1] <= n[2] {
                    1
                } else {
                    2
                };
                for x in 0..3 {
                    line.owners[x] -= u16::from(x != to && n[x] > 2);
                }
                let slot = line.slots[to].as_mut_ptr();
                store(slot, v);
                learn(v, 1, slot);
                line.owners[to] = mark | 2;
                *line.once.as_mut_ptr().add(k - 3) = 0;
            }
        }
        s
    }
}

/// What the shares of all sixteen come to, nearly.
const ALL: u32 = PROB_ONE - 24;
/// Every one has at least so much.
const FLOOR: u32 = 2;
/// Shares of 32768 for sixteen logarithms.
#[inline(always)]
unsafe fn shares(z: __m256i) -> __m256i {
    // against the largest one, which is certain not to be negative
    let flip = _mm_set1_epi16(0x7fff);
    let most = _mm_max_epi16(_mm256_castsi256_si128(z), _mm256_extracti128_si256::<1>(z));
    let most = _mm_sub_epi16(flip, _mm_minpos_epu16(_mm_sub_epi16(flip, most)));
    let x = _mm256_subs_epi16(z, _mm256_broadcastw_epi16(most));
    let x = _mm256_max_epi16(x, _mm256_set1_epi16(-15 * 256));
    // two to the power of that: the whole part from a table, straight lines between
    let whole = _mm256_and_si256(_mm256_srai_epi16::<8>(x), _mm256_set1_epi16(15));
    let whole = _mm256_or_si256(whole, _mm256_set1_epi16(0x80 << 8));
    let high = _mm256_shuffle_epi8(twice([128, 0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 4, 8, 16, 32, 64]), whole);
    let low = _mm256_shuffle_epi8(twice([0, 1, 2, 4, 8, 16, 32, 64, 128, 0, 0, 0, 0, 0, 0, 0]), whole);
    let power = _mm256_or_si256(_mm256_slli_epi16::<8>(high), low);
    let rest = _mm256_or_si256(_mm256_and_si256(x, _mm256_set1_epi16(255)), _mm256_set1_epi16(256));
    let p = _mm256_mulhi_epu16(_mm256_slli_epi16::<7>(rest), power); // 2^14 for the largest
    let all = (sum(_mm256_madd_epi16(p, _mm256_set1_epi16(1))) as u32).max(1 << 14);
    let scale = ((PROB_ONE - 48) << 15) / all;
    let p = _mm256_mulhi_epu16(_mm256_add_epi16(p, p), _mm256_set1_epi16(scale.min(0xffff) as i16));
    _mm256_add_epi16(p, _mm256_set1_epi16(FLOOR as i16))
}
/// What comes before each of them.
#[inline(always)]
unsafe fn sums(share: __m256i) -> __m256i {
    let x = _mm256_add_epi16(share, _mm256_slli_si256::<2>(share));
    let x = _mm256_add_epi16(x, _mm256_slli_si256::<4>(x));
    let x = _mm256_add_epi16(x, _mm256_slli_si256::<8>(x));
    // the upper half does not know of the lower one yet
    let lower = _mm256_shuffle_epi8(_mm256_permute2x128_si256::<0x08>(x, x), _mm256_set1_epi16(0x0f0e));
    _mm256_sub_epi16(_mm256_add_epi16(x, lower), share)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::SLACK;
    use crate::codec::segments;

    /// In a stretch of zeros both contexts that need a hash have the same slot. How often it has learned chooses a row in tables, and there are no more than so many.
    #[test]
    fn slots_learn_so_often_and_no_more() {
        let mut text = Vec::new();
        for k in 0..4000usize {
            text.extend(core::iter::repeat_n(0, 3 + k % 5));
            text.push((k * k % 251) as u8 + 1);
        }
        let n = text.len();
        text.extend([0; SLACK]);
        let (mut room, mut space, mut out) = (Buffer::default(), segments::Space::default(), vec![0; n]);
        let code = |io: &mut segments::Encoder| unsafe { run(io, Memory::new(&mut room), text.as_mut_ptr(), n, n) };
        assert!(unsafe { segments::encode(n, out.as_mut_ptr(), n, &mut space, code) } != 0);
        let counts = || room[0].lines.iter().flat_map(|l| l.owners).map(|x| usize::from(x & !MARK));
        assert!(counts().any(|x| x == STEADY), "none has learned enough for this test");
        assert!(counts().all(|x| x <= STEADY), "{:?}", counts().max());
    }
}
