//! The optimal parser: a shortest path search over the positions of a block, with prices that follow the data.
//!
//! At every position it visits, the search tries a literal, the last four distances and a few new ones, with all
//! lengths up to sixteen. What it costs to get to each of the next sixteen positions stays in one register that moves
//! along, so a few instructions try all lengths of a candidate at once. A longer match is tried with its whole length,
//! and as a chain of hops for the lengths in between; those after the first cost only what the additional length does.
use crate::base::simd::*;
use core::hint::select_unpredictable;

use super::models::{MIN_MATCH, length_class};
use super::parse::{BIT, SequenceSink, common_length, estimate_literal_prices, log2_16};
use super::{Effort, FarMatch, MAX_DISTANCE, Parsing, Sequence};
use crate::base::heap::Roomy;
use crate::base::pool::cancel_point;
use crate::base::{likely, load, log2_floor, unlikely};

const HOP: usize = 16; // lengths tried at once
const STRETCH: u32 = 2048; // positions searched before a decision is made
const AGAIN: u32 = 64; // so many of them are left to the next search, which knows what follows
const LONG_ENOUGH: usize = 64; // such matches are taken without further search

// How a position was reached: with one of the last four distances, with a new one, or by a literal, which is the last
// number the rules allow.
const REPEAT: u32 = 0;
const FRESH: u32 = 4;
const WAYS: u32 = 16;
const LITERAL: u32 = WAYS - 1;
/// With the longest match, which comes after those from the tables.
const MOST_FRESH: usize = 9;

/// What distinguishes a normal search from a thorough one. Every byte of progress is worth PER_BYTE, which is taken off
/// all prices. That changes nothing about which way to a position is the cheapest and makes positions comparable: the
/// higher it is, the more positions are passed over.
trait Rules: 'static {
    const PER_BYTE: u32;
    const TABLES: usize;
    /// For so many bytes the match finder looks up the latest place where they occurred.
    const BYTES: [u32; 8];
    const TABLE_BITS: [u32; 8];

    const FRESH_COUNT: u32 = Self::TABLES as u32 + 1;
    const LONGEST: usize = FRESH as usize + Self::TABLES;
    /// Tables for less than four bytes hold positions modulo 65536, which is as far as they reach back. This is where
    /// the tables begin. The last one has the latest two places with the same eight bytes, modulo 65536 and the newer
    /// one in the lower half: candidates for the longest match.
    const OFFSET: [usize; 9] = {
        let mut at = [0; 9];
        let mut k = 0;
        while k < 8 {
            let size =
                if Self::BYTES[k] == 0 { 0 } else { (if Self::BYTES[k] < 4 { 2 } else { 4 }) << Self::TABLE_BITS[k] };
            at[k + 1] = at[k] + size;
            k += 1;
        }
        at
    };
    const SIZE: usize = Self::OFFSET[8] + (4 << BITS_8);
    /// Bytes that are looked at.
    const LOOK: u32 = if Self::BYTES[Self::TABLES - 1] > 8 { Self::BYTES[Self::TABLES - 1] } else { 8 };
}
struct Normal;
impl Rules for Normal {
    const PER_BYTE: u32 = 3;
    const TABLES: usize = 4;
    const BYTES: [u32; 8] = [2, 3, 4, 6, 0, 0, 0, 0];
    const TABLE_BITS: [u32; 8] = [12, 13, 15, 16, 0, 0, 0, 0];
}
struct Thorough;
impl Rules for Thorough {
    const PER_BYTE: u32 = 0;
    const TABLES: usize = 8;
    // About a megabyte in all: with every thread at work, larger tables would live in main memory, which is far too
    // slow. What lies farther back comes from the search over the whole stream.
    const BYTES: [u32; 8] = [2, 3, 4, 5, 6, 8, 12, 16];
    const TABLE_BITS: [u32; 8] = [12, 13, 15, 16, 15, 15, 15, 15];
}

// A cost in the search is a 16-bit number: 1/16 bits in relation to the position the search is at, which is at BASE,
// times eight. The lowest bits hold the way instead, which comes along for free.
const SCALE: u32 = 3;
const BASE: u32 = 1024;
const NEVER: u16 = 0xffff; // sums stop here
/// A position nobody has reached yet. While the search approaches, this number shrinks by what the literals on the way
/// cost, but not as far as the price of a real match (some 20000 at most).
const UNKNOWN: u16 = 48000;

#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Lanes([u16; HOP]);
impl Lanes {
    #[inline(always)]
    unsafe fn get(&self) -> __m256i {
        _mm256_load_si256(self.0.as_ptr().cast())
    }
}

// What the search needs to know about the way to a position: whether the last match was a repeat, and the number of
// literals since, up to a limit. Two more contexts follow a full hop, which may go on; both count as no literals.
const RUNS: u32 = 32;
const CONTEXTS: usize = 3 * RUNS as usize + 1;
const fn context(repeat: bool, run: u32) -> u32 {
    (if repeat { RUNS } else { 0 }) + run
}
const fn after_full_hop(repeat: bool) -> u32 {
    (if repeat { 3 } else { 2 }) * RUNS
}

/// Moves lanes down by k + 1: bytes to take from the same half, bytes to take from the upper half, what comes in.
#[derive(Clone, Copy)]
#[repr(C)]
struct Slide {
    same: Lanes,
    upper: Lanes,
    fill: Lanes,
}
#[repr(C, align(32))]
struct Tables {
    /// Added to prices: the way, and `never` for the lengths a match does not have. Lane k is for length k + 1.
    reach: [[Lanes; 33]; FRESH as usize + MOST_FRESH],
    slide: [Slide; HOP],
    /// The last distances after a step, by way. The first of them is put in separately.
    keep: [[u8; 16]; WAYS as usize],
    /// The next context, by way and whether the step was a full hop (+ HOP).
    next: [[u8; 4 * RUNS as usize]; 2 * HOP],
}
static TABLES: Tables = {
    let none = Lanes([0; HOP]);
    let mut t = Tables {
        reach: [[none; 33]; FRESH as usize + MOST_FRESH],
        slide: [Slide { same: none, upper: none, fill: none }; HOP],
        keep: [[0; 16]; WAYS as usize],
        next: [[0; 4 * RUNS as usize]; 2 * HOP],
    };
    let mut way = 0;
    while way < FRESH as usize + MOST_FRESH {
        let mut len = 0;
        while len <= 32 {
            let mut k = 0;
            while k < HOP {
                let has = k + 1 >= MIN_MATCH as usize && k < len;
                t.reach[way][len].0[k] = if has { way as u16 } else { NEVER };
                k += 1;
            }
            len += 1;
        }
        way += 1;
    }
    const fn bytes(lane: usize) -> u16 {
        ((2 * lane + 1) << 8 | 2 * lane) as u16
    }
    let mut skip = 0;
    while skip < HOP {
        let mut k = 0;
        while k < HOP {
            let from = k + skip + 1;
            t.slide[skip].same.0[k] = if from / 8 == k / 8 { bytes(from % 8) } else { 0x8080 };
            t.slide[skip].upper.0[k] = if k < 8 && from >= 8 && from < HOP { bytes(from - 8) } else { 0x8080 };
            t.slide[skip].fill.0[k] = if from >= HOP { UNKNOWN } else { 0 };
            k += 1;
        }
        skip += 1;
    }
    let mut way = 0;
    while way < WAYS {
        // the one that goes, or goes to the front
        let out = if way < FRESH {
            way
        } else if way == LITERAL {
            0
        } else {
            3
        };
        let mut i = 0;
        while i < 16 {
            let k = i / 4;
            let from = if k > out {
                k
            } else if k != 0 {
                k - 1
            } else {
                0
            };
            t.keep[way as usize][i as usize] = (4 * from + i % 4) as u8;
            i += 1;
        }
        way += 1;
    }
    let mut c = 0;
    while c < CONTEXTS as u32 {
        let (full, repeat) = (c >= 2 * RUNS, c / RUNS % 2 != 0);
        let run = if full { 0 } else { c % RUNS };
        let longer = if run + 1 < RUNS - 1 { run + 1 } else { RUNS - 1 };
        t.next[LITERAL as usize][c as usize] = context(repeat, longer) as u8;
        let mut way = 0;
        while way < LITERAL {
            // a hop that goes on is not a new match
            let now = if full && way == REPEAT { repeat } else { way < FRESH };
            t.next[way as usize][c as usize] = context(now, 0) as u8;
            t.next[HOP + way as usize][c as usize] = after_full_hop(now) as u8;
            way += 1;
        }
        c += 1;
    }
    t
};

// ---- prices

const fn scaled(price: u32) -> u32 {
    price << SCALE & !(WAYS - 1)
}
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Head {
    fresh: u32, // each value twice, ready to be spread over a register
    older: [u32; 3],
    literal: u32, // NEVER minus the price
}

/// Rows of prices as the search adds them up, made from counts of what was decided so far.
#[repr(C, align(64))]
struct Prices {
    head: [Head; CONTEXTS],
    last: [Lanes; CONTEXTS], // a match with the last distance
    fresh: [Lanes; 33],      // length and distance, by leading zeros of the distance minus one
    older: Lanes,            // length of a match with one of the distances before the last
    /// What a match costs more than one of a full hop, by length: with a new distance or a repeated one (+ 1), from its
    /// beginning or after a full hop (+ 2).
    extra: [[i16; LONG_ENOUGH]; 4],

    heads: [[[u32; 5]; 4]; 2], // after a repeat or not, literals, way
    runs: [u32; 16],           // literals beyond three
    lens: [[u32; 16]; 3],      // last distance, older one, new one; length
    slots: [[u32; 16]; 5],     // length class; class of the distance
    beyond: [[u32; 16]; 2],    // new distance or not; logarithm of the length beyond a hop
    seen: u32,
}
/// The first symbol of a distance: its logarithm in steps of two.
const fn slot_class(zeros: u32) -> u32 {
    if zeros >= 31 { 0 } else { (31 - zeros) >> 1 }
}
fn cost(part: u32, whole: u32) -> u32 {
    log2_16(whole).wrapping_sub(log2_16(part)).min(14 * BIT)
}
fn to_prices(c: &[u32; 16]) -> [u32; 16] {
    let sum = c.iter().map(|x| 8 * x + 1).sum();
    c.map(|x| cost(8 * x + 1, sum))
}

impl Prices {
    fn new() -> Self {
        const RUN: [u32; 4] = [12, 3, 2, 3];
        const KIND: [u32; 5] = [3, 1, 1, 1, 6];
        let none = Lanes([0; HOP]);
        Self {
            head: [Head { fresh: 0, older: [0; 3], literal: 0 }; CONTEXTS],
            last: [none; CONTEXTS],
            fresh: [none; 33],
            older: none,
            extra: [[0; LONG_ENOUGH]; 4],
            heads: [core::array::from_fn(|r| core::array::from_fn(|k| RUN[r] * KIND[k])); 2],
            runs: core::array::from_fn(|i| if i < 8 { 6 } else { 2 }),
            lens: [core::array::from_fn(|i| match i {
                0..4 => 20,
                4..8 => 10,
                _ => 4,
            }); 3],
            slots: [core::array::from_fn(|i| if i < 11 { 8 } else { 1 }); 5],
            beyond: [core::array::from_fn(|i| match i {
                0..6 => 4,
                6..10 => 1,
                _ => 0,
            }); 2],
            seen: 0,
        }
    }

    /// way: FRESH for a new distance, else which of the last ones it is
    #[inline(always)]
    fn count<R: Rules>(&mut self, after_repeat: bool, run: u32, way: u32, len: u32, distance: u32) {
        let fresh = u32::from(way == FRESH);
        self.heads[usize::from(after_repeat)][run.min(3) as usize][way as usize] += 1;
        self.runs[run.wrapping_sub(3).min(15) as usize] += u32::from(run >= 3);
        self.lens[(u32::from(way > 0) + fresh) as usize][(len - MIN_MATCH).min(15) as usize] += 1;
        self.slots[length_class(len) as usize][slot_class((distance - 1).leading_zeros()) as usize] += fresh;
        if len > HOP as u32 {
            self.beyond[usize::from(way < FRESH)][log2_floor(len - HOP as u32).min(15) as usize] += 1;
        }
        self.seen += 1;
        if unlikely(self.seen == 512) {
            self.seen = 0;
            self.update::<R>();
            let heads = self.heads.as_flattened_mut().as_flattened_mut();
            let others = [&mut self.runs[..], self.lens.as_flattened_mut(), self.slots.as_flattened_mut()];
            for c in heads.iter_mut().chain(others.into_iter().flatten()).chain(self.beyond.as_flattened_mut()) {
                *c -= *c >> 2;
            }
        }
    }

    #[inline(never)]
    fn update<R: Rules>(&mut self) {
        // As the search wants it. The way is added there.
        let lane = |price: u32, len: u32| scaled((BASE + price).wrapping_sub(len * R::PER_BYTE)) as u16;
        const FULL: u32 = HOP as u32;
        let len_price = self.lens.each_ref().map(to_prices);
        let slot_price = self.slots.each_ref().map(to_prices);
        for zeros in 0..=32u32 {
            // after the class: which of its two logarithms, and all lower bits
            let bits = (if zeros > 31 { 0 } else { 32 - zeros }).max(2) * BIT;
            for l in MIN_MATCH..=FULL {
                let slot = slot_price[length_class(l) as usize][slot_class(zeros) as usize];
                self.fresh[zeros as usize].0[l as usize - 1] =
                    lane(len_price[2][(l - MIN_MATCH) as usize] + slot + bits, l);
            }
        }
        let mut going_on = [Lanes([0; HOP]); 2];
        for k in 0..2 {
            // new distance, repeated one
            let logarithm = to_prices(&self.beyond[k]);
            // Beyond a full hop there is an escape symbol, the logarithm of the rest, and its bits.
            let price = |len: u32| {
                let p = &len_price[if k != 0 { 0 } else { 2 }];
                let hop = p[(FULL - MIN_MATCH) as usize];
                if len == FULL {
                    return hop;
                }
                let rest = log2_floor(len - FULL);
                (p[15] + logarithm[rest as usize] + rest * BIT).max(hop + BIT / 4)
            };
            let more = |len: u32, than: u32| {
                scaled(price(len).wrapping_sub(price(than)).wrapping_sub((len - than) * R::PER_BYTE)) as i16
            };
            for l in 1..=FULL {
                going_on[k].0[l as usize - 1] = lane(price(FULL + l).wrapping_sub(price(FULL)), l);
            }
            for l in FULL + 1..LONG_ENOUGH as u32 {
                self.extra[k][l as usize] = more(l, FULL);
                self.extra[k + 2][l as usize] = more(FULL + l, 2 * FULL);
            }
        }
        for l in MIN_MATCH..=FULL {
            self.older.0[l as usize - 1] = lane(len_price[1][(l - MIN_MATCH) as usize], l);
        }

        // A literal costs what makes the run at least that long; the match that ends the run pays for the run being no
        // longer, and for its kind. Both are never negative.
        let mut longer = [0u32; 17]; // runs of at least three, by how many more there are
        for i in (0..16).rev() {
            longer[i] = longer[i + 1] + 8 * self.runs[i] + 1;
        }
        let mut c = 0;
        while c < CONTEXTS as u32 {
            let going = c >= 2 * RUNS;
            let repeat = (c / RUNS % 2) as usize;
            let counts = &self.heads[repeat];
            let run = if going { 0 } else { c % RUNS };
            let r = run.min(3) as usize;
            let beyond_three = if run < 3 { 0 } else { (run - 3).min(15) as usize };
            let mut at_least = [0u32; 5];
            for i in (0..4).rev() {
                at_least[i] = at_least[i + 1] + counts[i].iter().map(|n| 8 * n + 1).sum::<u32>();
            }
            let stop = if run < 3 {
                0
            } else {
                cost(8 * self.runs[beyond_three] + 1, longer[beyond_three])
                    + if beyond_three == 15 { 3 * BIT } else { 0 }
            };
            let kind = |k: u32| cost(8 * counts[r][k as usize] + 1, at_least[r]) + stop;
            let twice = |v: u32| scaled(v) * 0x10001;
            let literal = if run < 3 {
                cost(at_least[r + 1], at_least[r])
            } else if beyond_three < 15 {
                cost(longer[beyond_three + 1], longer[beyond_three])
            } else {
                BIT / 8
            };
            self.head[c as usize] = Head {
                fresh: twice(kind(FRESH)),
                older: [twice(kind(1)), twice(kind(2)), twice(kind(3))],
                literal: u32::from(NEVER) - (u32::from(lane(literal, 1)) | LITERAL),
            };
            if going {
                self.last[c as usize] = going_on[repeat];
            } else {
                for l in MIN_MATCH..=FULL {
                    let price = lane(len_price[0][(l - MIN_MATCH) as usize], l);
                    self.last[c as usize].0[l as usize - 1] = price.wrapping_add(scaled(kind(REPEAT)) as u16);
                }
            }
            c += if c < 2 * RUNS { 1 } else { RUNS };
        }
    }
}

// ---- candidates for new distances
//
// The match finder works ahead of the search, for some hundred positions at once. A distance is a number to add to a
// position.

/// The distances to try at a position, by way: the last ones on the cheapest way here, and new ones.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Node {
    back: [i32; 16],
}
impl Node {
    #[inline(always)]
    unsafe fn last(&self) -> __m128i {
        _mm_load_si128(self.back.as_ptr().cast())
    }
    #[inline(always)]
    unsafe fn set_last(&mut self, v: __m128i) {
        _mm_store_si128(self.back.as_mut_ptr().cast(), v);
    }
}

const FACTOR: u64 = 0x9E37_79B9_7F4A_7C15; // for hashes

/// The larger one of two ratings, see `rate()`. It cannot be foreseen, so there should be no branch. The comparison is
/// a little off (if only the last bit differs, either will do), as the compiler would see a plain maximum in it and
/// forget the hint.
#[inline(always)]
fn larger(a: u64, b: u64) -> u64 {
    select_unpredictable((a | 1) < b, b, a)
}

/// Pairs of positions share the longest match. It is chosen for the second one.
#[derive(Clone, Copy)]
#[repr(C)]
struct Step {
    back: i32,
    end: u32,    // in the block, as far as it is known
    before: u32, // so many bytes before the second position agree as well, up to four
}
const BATCH: u32 = 192; // positions prepared at once
const LEAD: u32 = 96; // those that may still change
const LOOK_AHEAD: u32 = BATCH + LEAD;
const STEPS: usize = (STRETCH as usize + HOP + LOOK_AHEAD as usize) / 2 + 2;
const BITS_8: u32 = 13;
const FIRST: u32 = 4; // rate() looks at so many bytes before a match, which must be there
const NO_STEP: Step = Step { back: -1, end: 0, before: 0 }; // the byte before is a candidate that is always there

/// How good a match is around p + 4. The number grows with the length from there on (up to 28), then with the number of
/// equal bytes right before, up to four, and then with proximity. Its lower half is the distance.
#[inline(always)]
unsafe fn rate(p: *const u8, here: __m256i, back: i32) -> u64 {
    let there: __m256i = load(p.wrapping_offset(back as isize));
    let same = _mm256_movemask_epi8(_mm256_cmpeq_epi8(here, there)) as u32;
    let other = !same & !15;
    u64::from((other ^ other.wrapping_sub(1)) & (same | !15)) << 32 | u64::from(back as u32)
}
#[inline(always)]
unsafe fn hash_of(p: *const u8) -> u64 {
    load::<u64>(p).wrapping_mul(FACTOR)
}
/// The entry of table K for the bytes at p.
#[inline(always)]
unsafe fn latest<R: Rules, const K: usize>(tables: *mut u8, p: *const u8, mut hash: u64) -> *mut u8 {
    let (bytes, bits) = (const { R::BYTES[K] }, const { R::TABLE_BITS[K] });
    if bytes > 8 {
        let v = load::<u64>(p);
        let w = load::<u64>(p.add(bytes as usize - 8)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        hash = (v ^ w ^ v >> 29).wrapping_mul(FACTOR);
    }
    // the upper bits of the product depend on all bytes, those farther down only on the first few
    let place = (hash >> (8 * bytes.min(8) - bits) & ((1 << bits) - 1)) as usize;
    tables.add(const { R::OFFSET[K] } + place * if bytes < 4 { 2 } else { 4 })
}
/// Calls a macro for every table there may be.
macro_rules! each_table {
    ($one:ident) => {
        $one!(0);
        $one!(1);
        $one!(2);
        $one!(3);
        $one!(4);
        $one!(5);
        $one!(6);
        $one!(7);
    };
}
/// Looks up the bytes at position i in all tables, and remembers it there.
#[inline(always)]
unsafe fn look<R: Rules>(tables: *mut u8, p: *const u8, hash: u64, i: u32, node: *mut Node) {
    let back = (&raw mut (*node).back).cast::<i32>().add(FRESH as usize);
    macro_rules! one {
        ($k:literal) => {
            if $k < R::TABLES {
                let entry = latest::<R, $k>(tables, p, hash);
                if const { R::BYTES[$k] < 4 } {
                    let entry: *mut u16 = entry.cast();
                    *back.add($k) = (u32::from(*entry).wrapping_sub(i) | 0xffff_0000) as i32;
                    *entry = i as u16;
                } else {
                    let entry: *mut u32 = entry.cast();
                    *back.add($k) = (*entry).wrapping_sub(i) as i32;
                    *entry = i;
                }
            }
        };
    }
    each_table!(one);
}
/// Remembers position i as one with these eight bytes. Returns the entry as it was.
#[inline(always)]
unsafe fn remember<R: Rules>(tables: *mut u8, hash: u64, i: u32) -> u32 {
    let same = tables.add(R::OFFSET[8]).cast::<u32>().add((hash >> (64 - BITS_8)) as usize);
    let before = *same;
    *same = before << 16 | (i & 0xffff);
    before
}

/// Finds candidates for every position: the latest places with the same bytes, for a few lengths, which are the nearest
/// matches of at least that length; and the longest match around.
///
/// The latest place with the same bytes is seldom the one that agrees for longest. But most long matches have a few
/// bytes somewhere that did not occur anywhere else since, and those lead to it. So the longest match known so far is
/// kept while the finder goes on, and when a longer one turns up, it is followed back to where it begins. For that the
/// finder has to be some way ahead of the search. Matches from far away come from the search over the whole stream.
struct Finder<'a, R> {
    base: *const u8,
    n: u32, // size of the block and of the stream before it
    before: u32,
    hints: &'a [FarMatch],
    next_hint: usize,
    node: *mut Node,
    step: *mut Step,
    offered: *mut u64, // the best hint for a step, see rate()
    tables: *mut u8,
    place: u32, // position of the first node; nodes prepared; those that will not change
    ready: u32,
    settled: u32,
    longest: i32, // the longest match at the end of what is prepared
    rules: core::marker::PhantomData<R>,
}
impl<'a, R: Rules> Finder<'a, R> {
    unsafe fn new(
        base: *const u8, n: u32, before: u32, hints: &'a [FarMatch], stage: *mut Stage,
        tables: &mut crate::base::Buffer<u32>,
    ) -> Self {
        tables.resize(R::SIZE / 4);
        let tables: *mut u8 = tables.mut_ptr().cast();
        core::ptr::write_bytes(tables, 0, R::OFFSET[8]);
        core::slice::from_raw_parts_mut(tables.add(R::OFFSET[8]).cast::<u32>(), 1 << BITS_8).fill(FIRST << 16 | FIRST);
        Self {
            base,
            n,
            before,
            hints,
            next_hint: 0,
            node: (&raw mut (*stage).node).cast(),
            step: (&raw mut (*stage).step).cast::<Step>().add(1), // the one before the first is there, too
            offered: (&raw mut (*stage).hint).cast(),
            tables,
            place: 0,
            ready: 0,
            settled: 0,
            longest: -1,
            rules: core::marker::PhantomData,
        }
    }

    /// The search goes on at position `at` of the block. Returns its place among the nodes.
    unsafe fn move_to(&mut self, at: u32) -> u32 {
        let to = at & !1;
        let passed = to - self.place;
        if passed < self.ready {
            self.ready -= passed;
            core::ptr::copy(self.node.add(passed as usize), self.node, self.ready as usize);
            let first = self.step.sub(1);
            core::ptr::copy(first.add(passed as usize / 2), first, self.ready as usize / 2 + 1);
        } else {
            self.skip(self.place + self.ready, to);
            while self.next_hint < self.hints.len() && self.hints[self.next_hint].at < to {
                self.next_hint += 1;
            }
            self.ready = 0;
            *self.step.sub(1) = NO_STEP;
        }
        self.settled = self.ready.saturating_sub(LEAD);
        self.place = to;
        at - to
    }
    /// Prepares the next nodes. The search has come to node i.
    #[inline(never)]
    unsafe fn prepare(&mut self, i: u32) {
        let all = (self.n - self.place + 1) & !1;
        let stop = (self.ready + BATCH).min(all);
        self.rate_hints(stop);
        self.find(stop);
        self.follow_back(i as usize / 2, stop as usize / 2);
        self.ready = stop;
        self.settled = if stop == all { u32::MAX } else { stop - LEAD };
    }
    /// Called when the search has come to node i, for what is not chosen before.
    #[inline(always)]
    unsafe fn complete(&self, i: u32) {
        let s = self.step.add(i as usize / 2);
        // the first of a pair may lie before the match
        let earlier = (i & 1) + (*s).before == 0;
        let back = (*s.sub(usize::from(earlier))).back;
        *(&raw mut (*self.node.add(i as usize)).back).cast::<i32>().add(R::LONGEST) = back;
    }

    /// Whether there are enough bytes around position `at` for rate(), all of them in the block.
    #[inline(always)]
    fn inside(&self, at: u32) -> bool {
        at > FIRST + 2 && at + 28 <= self.n
    }

    #[inline(never)]
    unsafe fn rate_hints(&mut self, stop: u32) {
        for k in self.ready as usize / 2..stop as usize / 2 {
            *self.offered.add(k) = u64::from(NO_STEP.back as u32);
        }
        while let Some(hint) = self.hints.get(self.next_hint) {
            if hint.at >= self.place + stop {
                break;
            }
            // Hints come from anywhere in the stream, so their bytes should be on the way before they are needed.
            if let Some(soon) = self.hints.get(self.next_hint + 24) {
                let p = self.base.wrapping_add(soon.at as usize).wrapping_sub(soon.distance as usize);
                _mm_prefetch::<_MM_HINT_T0>(p.cast());
            }
            self.next_hint += 1;
            let at = hint.at | 1;
            if unlikely(!self.inside(at)) {
                continue;
            }
            let p = self.base.offset(at as isize - 4); // may lie before the block
            let best = self.offered.add((at - self.place) as usize / 2);
            *best = larger(*best, rate(p, load(p), (hint.distance as i32).wrapping_neg()));
        }
    }

    /// Finds candidates for the nodes from `ready` to `stop`.
    #[inline(never)]
    unsafe fn find(&mut self, stop: u32) {
        let (base, tables) = (self.base, self.tables);
        let mut longest = self.longest;
        let mut node = self.node.add(self.ready as usize);
        let mut step = self.step.add(self.ready as usize / 2);
        let mut offered = self.offered.add(self.ready as usize / 2);
        let mut i = self.place + self.ready;
        while i != self.place + stop {
            let at = i + 1;
            if unlikely(!self.inside(at)) {
                // Near the end the last candidate has to do: what lies behind the block may be anything, and no
                // decision must depend on it.
                for k in 0..2 {
                    let p = base.wrapping_add((i + k) as usize);
                    let node = node.add(k as usize);
                    if i + k > 0 && i + k + R::LOOK <= self.n {
                        look::<R>(tables, p, hash_of(p), i + k, node);
                    } else {
                        (&mut (*node).back)[FRESH as usize..][..R::TABLES].fill(-1);
                    }
                }
                *step = Step { back: longest, end: 0, before: 4 };
            } else {
                let (p, q) = (base.add(i as usize), base.add(at as usize));
                let (first, second) = (hash_of(p), hash_of(q));
                look::<R>(tables, p, first, i, node);
                look::<R>(tables, q, second, at, node.add(1));
                remember::<R>(tables, first, i);
                let places = remember::<R>(tables, second, at);
                let p = q.sub(4);
                let here: __m256i = load(p);
                let place = |low: u32| (low.wrapping_sub(at) | 0xffff_0000) as i32;
                let best = larger(
                    larger(rate(p, here, longest), *offered),
                    larger(rate(p, here, place(places & 0xffff)), rate(p, here, place(places >> 16))),
                );
                longest = best as i32;
                let rating = (best >> 32) as u32;
                *step = Step {
                    back: longest,
                    end: (at + 27).wrapping_sub((rating | 15).leading_zeros()),
                    before: (!(rating << 28)).leading_zeros(),
                };
            }
            i += 2;
            node = node.add(2);
            step = step.add(1);
            offered = offered.add(1);
        }
        self.longest = longest;
    }

    /// Offers every match to the steps before the one it was found at, from the last one to step `first`.
    #[inline(never)]
    unsafe fn follow_back(&mut self, first: usize, stop: usize) {
        let (mut back, mut end) = (0i32, 0u32); // the match that comes from behind, if any
        for k in (first..stop).rev() {
            let step = &mut *self.step.add(k);
            if step.back != back {
                if end > step.end {
                    let at = self.place + 2 * k as u32 + 1;
                    if unlikely(self.before + at < back.unsigned_abs() + 4) {
                        // the stream begins here
                        back = 0;
                        end = 0;
                        continue;
                    }
                    let p = self.base.offset(at as isize - 4); // may lie before the block
                    step.back = back;
                    let differ = load::<u32>(p) ^ load::<u32>(p.offset(back as isize));
                    step.before = differ.leading_zeros() / 8;
                } else {
                    if k < self.ready as usize / 2 {
                        return; // the same as last time from here on
                    }
                    back = step.back;
                }
            }
            end = end.max(step.end);
            step.end = end;
            if step.before < 2 {
                // it does not agree with the step before
                back = 0;
                end = 0;
            }
        }
    }

    /// Remembers positions without looking. Matches of two or three bytes are of no use at such a distance.
    unsafe fn skip(&mut self, mut i: u32, stop: u32) {
        let stride = if R::PER_BYTE == 0 {
            1
        } else if stop - i > 512 {
            8
        } else {
            2
        };
        while i < stop && i + R::LOOK <= self.n {
            let p = self.base.add(i as usize);
            let hash = hash_of(p);
            macro_rules! one {
                ($k:literal) => {
                    if $k < R::TABLES && const { R::BYTES[$k] >= 4 } {
                        *latest::<R, $k>(self.tables, p, hash).cast::<u32>() = i;
                    }
                };
            }
            each_table!(one);
            remember::<R>(self.tables, hash, i);
            i += stride;
        }
    }
}

// ---- working memory of the search, by position from its start

const NODES: usize = STRETCH as usize + HOP + LOOK_AHEAD as usize + 2;
/// On the way chosen: a match that ends here (none at the start), and the literals after it.
#[derive(Clone, Copy)]
#[repr(C)]
struct Turn {
    at: u16,
    literals: u16,
}
/// Of a match that is longer than a full hop.
#[derive(Clone, Copy)]
#[repr(C)]
struct End {
    cost: u32,
    from: u16,
    way: u16,
}
#[repr(C, align(64))]
struct Stage {
    node: [Node; NODES],
    from: [u16; NODES], // the position before on the cheapest way
    context: [u8; NODES],
    trail: [Turn; NODES],
    end: [End; NODES + LONG_ENOUGH], // the cheapest one, for the positions where there are any
    step: [Step; 1 + STEPS],
    hint: [u64; STEPS],
    prices: Prices,
}

// ---- the search

/// A long match that ends the search.
#[derive(Clone, Copy, Default)]
struct Leap {
    len: u32,
    back: i32,
}
/// The last distances after a step that used `distance`.
#[inline(always)]
unsafe fn after(last: __m128i, distance: i32, way: u32) -> __m128i {
    let keep = _mm_load_si128(TABLES.keep.as_ptr().add(way as usize).cast());
    _mm_insert_epi32::<0>(_mm_shuffle_epi8(last, keep), distance)
}
/// Which of the last distances this is, or FRESH.
#[inline(always)]
unsafe fn way_of(last: __m128i, distance: i32) -> u32 {
    let same = _mm_cmpeq_epi32(last, _mm_set1_epi32(distance));
    (_mm_movemask_ps(_mm_castsi128_ps(same)) as u32 | 1 << FRESH).trailing_zeros()
}

const SEQUENCES: usize = 2048; // coded at once
struct OptimalParser<'a, R> {
    base: *const u8,
    n: u32,
    out: &'a mut Vec<Sequence>,
    literal: *const u8,
    /// Of every byte by itself, or null if only `literal` tells.
    costs: *const u8,
    stage: *mut Stage,
    finder: Finder<'a, R>,
    // what was decided so far: literals, a match that may still grow, literals after it
    run: u32,
    open_len: u32,
    gap: u32,
    open_back: i32,
    after_repeat: bool,
    emitted: __m128i, // the last distances before the open match
}
impl<R: Rules> OptimalParser<'_, R> {
    unsafe fn run(&mut self, sink: &mut dyn SequenceSink) -> u32 {
        self.out.clear();
        // the first byte is a literal, so that every position has a predecessor
        let mut at = self.n.min(1);
        self.gap = at;
        let mut last = _mm_set1_epi32(-1);
        let mut ctx = context(false, at);
        while at < self.n {
            cancel_point();
            let start = self.finder.move_to(at);
            let mut leap = Leap::default();
            let rest = self.n - at;
            let stop = self.search(at - start, start, start + rest.min(STRETCH), start + rest, last, ctx, &mut leap);
            let complete = leap.len != 0 || at + (stop - start) == self.n;
            let done = self.retrace(start, stop, if complete { stop } else { stop - AGAIN });
            last = (*self.stage).node[done as usize].last();
            ctx = u32::from((*self.stage).context[done as usize]);
            at += done - start;
            if leap.len != 0 {
                self.emit(leap.len, leap.back);
                let way = way_of(last, leap.back);
                last = after(last, leap.back, way);
                ctx = context(way < FRESH, 0);
                at += leap.len;
            }
            if self.gap == 0 && self.open_len >= HOP as u32 {
                ctx = after_full_hop(ctx / RUNS % 2 != 0);
            }
            if self.out.len() >= SEQUENCES {
                sink.take(self.out);
                self.out.clear();
            }
        }
        if self.open_len != 0 {
            self.flush_match();
        }
        sink.take(self.out);
        self.gap
    }

    /// Finds the cheapest ways from node `start` to those behind it; node 0 belongs to position `place`. Returns the
    /// last one: it lies around `enough`, and not behind `limit`.
    #[inline(never)]
    unsafe fn search(
        &mut self, place: u32, start: u32, enough: u32, limit: u32, last: __m128i, ctx: u32, leap: &mut Leap,
    ) -> u32 {
        let stage = self.stage;
        let base = self.base.add(place as usize);
        let literals = self.literal;
        let nodes: *mut Node = (&raw mut (*stage).node).cast();
        let contexts: *mut u8 = (&raw mut (*stage).context).cast();
        let origins: *mut u16 = (&raw mut (*stage).from).cast();
        (*nodes.add(start as usize)).set_last(last);
        *contexts.add(start as usize) = ctx as u8;
        // Lane k belongs to position i + 1 + k: what it costs to get there, and the last stop on the way.
        let mut cost = _mm256_set1_epi16(UNKNOWN as i16);
        let mut from = _mm256_setzero_si256();
        let mut total = 0u32; // makes costs comparable that belong to searches from different positions
        let mut ends = 0u64; // which of the next 64 positions are ends of long matches
        let mut i = start;
        loop {
            if unlikely(ends as u16 != 0) {
                let mut costs: Lanes = core::mem::transmute(cost);
                let mut stops: Lanes = core::mem::transmute(from);
                self.compare_ends(i, ends as u16, total, &mut costs, &mut stops);
                cost = costs.get();
                from = stops.get();
                ends &= !0xffff;
            }
            if unlikely(i >= self.finder.settled) {
                self.finder.prepare(i);
            }
            self.finder.complete(i);
            let p = base.add(i as usize);
            let node = nodes.add(i as usize);
            let backs: *const i32 = (&raw const (*node).back).cast();
            let back_of = |way: u32| *backs.add(way as usize);
            let c = u32::from(*contexts.add(i as usize));
            let prices = &raw const (*stage).prices;
            let head = (&raw const (*prices).head).cast::<Head>().add(c as usize);
            let here: __m256i = load(p);
            // up to 32 bytes
            let equal = |way: u32| {
                let there: __m256i = load(p.wrapping_offset(back_of(way) as isize));
                let same = _mm256_movemask_epi8(_mm256_cmpeq_epi8(here, there)) as u32;
                _tzcnt_u32(same.wrapping_add(1))
            };
            let offer = |way: u32, len: u32, price: __m256i| {
                let reach = TABLES.reach.as_ptr().add(way as usize).cast::<Lanes>().add(len as usize);
                _mm256_adds_epu16(price, (*reach).get())
            };
            let spread = |twice: *const u32| _mm256_castps_si256(_mm256_broadcast_ss(&*twice.cast::<f32>()));

            // new distances
            let mut longest = 0; // not less than the longest one if that is longer than a full hop
            let mut best = _mm256_set1_epi16(NEVER as i16);
            let fresh = (&raw const (*prices).fresh).cast::<Lanes>();
            macro_rules! try_fresh {
                ($k:literal) => {
                    if $k < R::FRESH_COUNT {
                        let way = FRESH + $k;
                        let len = equal(way);
                        longest |= len;
                        let zeros = (!(back_of(way) as u32)).leading_zeros();
                        best = _mm256_min_epu16(best, offer(way, len, (*fresh.add(zeros as usize)).get()));
                    }
                };
            }
            each_table!(try_fresh);
            try_fresh!(8);
            best = _mm256_adds_epu16(best, spread(&raw const (*head).fresh));

            // the last distance
            let len = equal(REPEAT);
            longest |= len;
            let last_price = (*(&raw const (*prices).last).cast::<Lanes>().add(c as usize)).get();
            best = _mm256_min_epu16(best, offer(REPEAT, len, last_price));
            if unlikely(longest > HOP as u32) && self.long_matches(i, p, limit - i, total, &mut ends, leap) {
                return i;
            }

            // the ones before that: most of the time a look at two bytes shows that they are of no use
            let two = load::<u16>(p);
            let differs = |way: u32| load::<u16>(p.wrapping_offset(back_of(way) as isize)) != two;
            if !(differs(1) & differs(2) & differs(3)) {
                let older = (*prices).older.get();
                for way in 1..FRESH {
                    let kind = spread((&raw const (*head).older).cast::<u32>().add(way as usize - 1));
                    best = _mm256_min_epu16(best, offer(way, equal(way), _mm256_adds_epu16(older, kind)));
                }
            }
            if unlikely(i + HOP as u32 > limit) {
                best = _mm256_adds_epu16(best, TABLES.reach[0][(limit - i) as usize].get());
            }

            // a literal: no match covers a single byte, so the first lane is NEVER up to now
            let price = match self.costs.is_null() {
                true => *literals.add(usize::from(load::<u16>(p.sub(1)))),
                false => *self.costs.add(place as usize + i as usize),
            };
            let literal = scaled(price.into());
            let less = _mm_cvtsi32_si128((*head).literal.wrapping_sub(literal) as i32);
            best = _mm256_sub_epi16(best, _mm256_zextsi128_si256(less));

            let known = _mm256_min_epu16(cost, best);
            from = _mm256_blendv_epi8(_mm256_set1_epi16(i as i16), from, _mm256_cmpeq_epi16(known, cost));

            // The next position to look at is the one that is cheapest to reach: those before it are not worth it.
            let low = _mm_cvtsi128_si32(_mm_minpos_epu16(_mm256_castsi256_si128(known))) as u32;
            let high = _mm_cvtsi128_si32(_mm_minpos_epu16(_mm256_extracti128_si256::<1>(known))) as u32 + (8 << 16);
            let first = if (high as u16) < low as u16 { high } else { low };
            // Its cost becomes BASE.
            total = total.wrapping_add(first & 0xffff & !(WAYS - 1)).wrapping_sub(BASE << SCALE);
            let pass = |v: __m256i, first_cost: __m256i| {
                let mask = _mm256_set1_epi16(0i16.wrapping_sub(WAYS as i16));
                _mm256_add_epi16(
                    _mm256_sub_epi16(v, _mm256_and_si256(first_cost, mask)),
                    _mm256_set1_epi16((BASE << SCALE) as i16),
                )
            };

            // Most of the time that is a literal, whose cost is in the first lane. The branch lets the processor go on
            // before it knows the costs.
            if first % WAYS == LITERAL {
                let next_lanes =
                    |v: __m256i, end: __m256i| _mm256_alignr_epi8::<2>(_mm256_permute2x128_si256::<0x21>(v, end), v);
                cost = pass(
                    next_lanes(known, _mm256_set1_epi16(UNKNOWN as i16)),
                    _mm256_broadcastw_epi16(_mm256_castsi256_si128(known)),
                );
                from = next_lanes(from, from);
                let next = i as usize + 1;
                (*nodes.add(next)).set_last((*node).last());
                *contexts.add(next) = *TABLES.next[LITERAL as usize].as_ptr().add(c as usize);
                *origins.add(next) = i as u16;
                ends >>= 1;
                i += 1;
                if unlikely(i >= enough) {
                    return i;
                }
                continue;
            }

            let (skip, way) = (first >> 16, first % WAYS);
            let stops: Lanes = core::mem::transmute(from);
            let origin = u32::from(*stops.0.as_ptr().add(skip as usize));

            // move the lanes down so that they start behind it
            let slide = TABLES.slide.as_ptr().add(skip as usize);
            let moved = |v: __m256i| {
                _mm256_or_si256(
                    _mm256_shuffle_epi8(v, (*slide).same.get()),
                    _mm256_shuffle_epi8(_mm256_permute2x128_si256::<0x81>(v, v), (*slide).upper.get()),
                )
            };
            cost = pass(_mm256_or_si256(moved(known), (*slide).fill.get()), _mm256_set1_epi16(first as i16));
            from = moved(from);
            ends = ends.wrapping_shr(skip + 1);
            i += skip + 1;

            // the state there
            let before = nodes.add(origin as usize);
            let back = *(&raw const (*before).back).cast::<i32>().add(way as usize);
            (*nodes.add(i as usize)).set_last(after((*before).last(), back, way));
            *origins.add(i as usize) = origin as u16;
            let full = if i - origin == HOP as u32 { HOP as u32 } else { 0 };
            let next: *const u8 = TABLES.next.as_ptr().add((full + way) as usize).cast();
            *contexts.add(i as usize) = *next.add(usize::from(*contexts.add(origin as usize)));
            if unlikely(i >= enough) {
                return i;
            }
        }
    }
    /// Of several matches that go on after a full hop, the lanes keep the cheapest one rather than the longest. So each
    /// of them is offered to the position where it ends as well. If one is so long that it should be taken at once, the
    /// result is true. `rest` is the number of bytes from p to the end of the block.
    #[inline(never)]
    unsafe fn long_matches(
        &self, i: u32, p: *const u8, rest: u32, total: u32, ends: &mut u64, leap: &mut Leap,
    ) -> bool {
        let stage = self.stage;
        let backs = (*stage).node[i as usize].back;
        let prices = &(*stage).prices;
        let c = u32::from((*stage).context[i as usize]);
        let head = &prices.head[c as usize];
        let end_of_block = p.add(rest as usize);
        let mut best = Leap::default();
        const FULL: usize = HOP - 1;
        for way in 0..FRESH + R::FRESH_COUNT {
            let back = backs[way as usize];
            let there = p.wrapping_offset(back as isize);
            if load::<u16>(there) != load::<u16>(p) {
                continue;
            }
            let len = common_length(there, p, end_of_block);
            if len > best.len + 2 {
                best = Leap { len, back };
            }
            if len <= HOP as u32 || len >= LONG_ENOUGH as u32 {
                continue;
            }
            let hop = if way == REPEAT {
                u32::from(prices.last[c as usize].0[FULL])
            } else if way < FRESH {
                u32::from(prices.older.0[FULL]) + (head.older[way as usize - 1] & 0xffff)
            } else {
                u32::from(prices.fresh[(!(back as u32)).leading_zeros() as usize].0[FULL]) + (head.fresh & 0xffff)
            };
            let kind = if way == REPEAT && c >= 2 * RUNS { 2 + c / RUNS % 2 } else { u32::from(way < FRESH) };
            let extra = i32::from(prices.extra[kind as usize][len as usize]) as u32;
            let cost = total.wrapping_add(hop).wrapping_add(extra);
            let bit = 1u64 << (len - 1);
            let end = &mut (*stage).end[(i + len) as usize];
            if *ends & bit == 0 || cost < end.cost {
                *end = End { cost, from: i as u16, way: way as u16 };
            }
            *ends |= bit;
        }
        if best.len < LONG_ENOUGH as u32 {
            return false;
        }
        *leap = best;
        true
    }
    /// Compares the long matches that end at one of the next sixteen positions with what is known there. There is a bit
    /// for each of them.
    #[inline(never)]
    unsafe fn compare_ends(&self, i: u32, mut ends: u16, total: u32, cost: &mut Lanes, from: &mut Lanes) {
        while ends != 0 {
            let k = ends.trailing_zeros() as usize;
            ends &= ends - 1;
            let end = (*self.stage).end[i as usize + 1 + k];
            let here = (end.cost.wrapping_sub(total) as i32).clamp(WAYS as i32, i32::from(UNKNOWN));
            let with_way = here as u32 + u32::from(end.way);
            if with_way >= u32::from(cost.0[k]) {
                continue;
            }
            cost.0[k] = with_way as u16;
            from.0[k] = end.from;
        }
    }

    // ---- decisions

    /// Follows the ways back from `stop` to `start` and lists the sequences that end no later than `sure`. Returns the
    /// node where the last one of them ends, or a literal after it.
    unsafe fn retrace(&mut self, start: u32, stop: u32, sure: u32) -> u32 {
        let stage = self.stage;
        let contexts: *const u8 = (&raw const (*stage).context).cast();
        let origins: *const u16 = (&raw const (*stage).from).cast();
        let trail: *mut Turn = (&raw mut (*stage).trail).cast();
        let nodes: *const Node = (&raw const (*stage).node).cast();
        let mut count = 0;
        let mut i = stop;
        loop {
            // the context counts literals in a row, up to a limit
            let mut literals = 0;
            loop {
                let run = u32::from(*contexts.add((i - literals) as usize)) % RUNS;
                literals = (literals + run).min(i - start);
                if run != RUNS - 1 || literals >= i - start {
                    break;
                }
            }
            i -= literals;
            *trail.add(count) = Turn { at: i as u16, literals: literals as u16 };
            count += 1;
            if i == start {
                break;
            }
            i = u32::from(*origins.add(i as usize));
        }
        loop {
            count -= 1;
            let t = *trail.add(count);
            let at = u32::from(t.at);
            if at != start {
                self.emit(at - u32::from(*origins.add(at as usize)), (*nodes.add(at as usize)).back[0]);
            }
            let literals = u32::from(t.literals).min(sure - at);
            self.gap += literals;
            if count == 0 || u32::from((*trail.add(count - 1)).at) > sure {
                return at + literals;
            }
        }
    }
    /// Takes a match that follows `gap` literals. It stays open, as hops with the same distance make one match.
    #[inline(always)]
    unsafe fn emit(&mut self, len: u32, back: i32) {
        if unlikely(self.gap == 0 && back == self.open_back) {
            self.open_len += len;
            return;
        }
        if likely(self.open_len != 0) {
            self.flush_match();
        }
        self.run = self.gap;
        self.gap = 0;
        self.open_len = len;
        self.open_back = back;
    }
    #[inline(always)]
    unsafe fn flush_match(&mut self) {
        let way = way_of(self.emitted, self.open_back);
        let distance = self.open_back.wrapping_neg() as u32;
        (*self.stage).prices.count::<R>(self.after_repeat, self.run, way, self.open_len, distance);
        self.after_repeat = way < FRESH;
        self.out.add(Sequence { literals: self.run, length: self.open_len, distance });
        self.emitted = after(self.emitted, self.open_back, way);
    }
}

unsafe fn parse_with<R: Rules>(
    base: *const u8, n: u32, before: u32, hints: &[FarMatch], sink: &mut dyn SequenceSink, prices: *mut u8,
    ws: &mut Parsing,
) -> u32 {
    ws.search.resize(size_of::<Stage>());
    let stage: *mut Stage = ws.search.mut_ptr().cast();
    if !ws.knows_costs {
        (&raw mut (*stage).prices).write(Prices::new());
    }
    (*stage).prices.seen = 0;
    (*stage).prices.update::<R>();
    let mut parser = OptimalParser::<R> {
        base,
        n,
        out: &mut ws.sequences,
        literal: prices,
        costs: if ws.knows_costs { ws.costs.ptr() } else { core::ptr::null() },
        stage,
        finder: Finder::new(base, n, before, hints, stage, &mut ws.tables),
        run: 0,
        open_len: 0,
        gap: 0,
        open_back: 0,
        after_repeat: false,
        emitted: _mm_set1_epi32(-1),
    };
    parser.run(sink)
}

pub(super) unsafe fn parse(
    base: *const u8, n: u32, before: usize, hints: &[FarMatch], effort: Effort, sink: &mut dyn SequenceSink,
    prices: *mut u8, ws: &mut Parsing,
) -> u32 {
    if !ws.knows_costs {
        estimate_literal_prices(base, n as usize, prices, &mut ws.pairs);
    }
    let reach = before.min(MAX_DISTANCE as usize) as u32;
    if effort == Effort::Thorough {
        parse_with::<Thorough>(base, n, reach, hints, sink, prices, ws)
    } else {
        parse_with::<Normal>(base, n, reach, hints, sink, prices, ws)
    }
}
