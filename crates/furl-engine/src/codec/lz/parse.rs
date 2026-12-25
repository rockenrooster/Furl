//! Splits a block into literals and matches: the fast way, and what all parsers share.
use core::arch::x86_64::*;

use super::{Effort, FarMatch, HINT_REACH, MAX_DISTANCE, Parsing, Sequence, optimal};
use crate::base::heap::Roomy;
use crate::base::{likely, load, log2_floor, unlikely};
use crate::codec::quick;
use crate::codec::quick::search::{Finder, Sink, search};

/// Prices are in 1/16 bit.
pub const BIT: u32 = 16;

/// log2(1 + i/64) * 16 by repeated squaring.
static FRACTION: [u8; 64] = {
    let mut t = [0; 64];
    let mut i = 0;
    while i < 64 {
        let (mut v, mut r, mut bit) = (1.0 + i as f64 / 64.0, 0.0, 0.5);
        let mut k = 0;
        while k < 12 {
            v *= v;
            if v >= 2.0 {
                v /= 2.0;
                r += bit;
            }
            bit /= 2.0;
            k += 1;
        }
        t[i] = (r * 16.0 + 0.5) as u8;
        i += 1;
    }
    t
};
/// log2(x) * 16 for x >= 1, good to about 1/16 bit.
#[inline(always)]
pub const fn log2_16(x: u32) -> u32 {
    let zeros = x.leading_zeros();
    (31 - zeros) * 16 + FRACTION[(x << zeros >> 25 & 63) as usize] as u32
}

/// How many bytes from b on, but not beyond b_end, equal those from a on.
#[inline(always)]
pub unsafe fn common_length(mut a: *const u8, mut b: *const u8, b_end: *const u8) -> u32 {
    let s = b;
    let left = |b: *const u8| b_end as usize - b as usize;
    if likely(left(b) >= 8) {
        let x = load::<u64>(a) ^ load::<u64>(b);
        if likely(x != 0) {
            return x.trailing_zeros() >> 3;
        }
        a = a.add(8);
        b = b.add(8);
    }
    while left(b) >= 32 {
        let ne = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(load(a), load(b))) as u32);
        if ne != 0 {
            return b.offset_from(s) as u32 + ne.trailing_zeros();
        }
        a = a.add(32);
        b = b.add(32);
    }
    while b < b_end && *a == *b {
        a = a.add(1);
        b = b.add(1);
    }
    b.offset_from(s) as u32
}

/// Takes the sequences of a block as they are decided.
pub trait SequenceSink {
    unsafe fn take(&mut self, sequences: &[Sequence]);
}

#[derive(Clone, Copy, Default)]
struct Match {
    gain: i32,
    len: u32,
    distance: u32,
}

// ---- the fast parser
//
// One look at the latest place with the same four and with the same eight bytes, one at the last two distances. A match
// has to save more than its successor by one position does. Literals count with their average price.

/// What does not change while a block is parsed. By value, so that all of it stays in registers.
#[derive(Clone, Copy)]
struct Fast {
    base: *const u8,
    end: *const u8,
    before: u32,
    t4: *mut u32,
    t8: *mut u32,
    bits: u32,
    literal: i32,
}
struct Hints<'a> {
    all: &'a [FarMatch],
    next: usize,
}

unsafe fn parse_fast(
    base: *const u8, n: u32, before: usize, hints: &[FarMatch], sink: &mut dyn SequenceSink, ws: &mut Parsing,
) -> u32 {
    // enough entries to remember a good part of the block, few enough to stay close to the processor
    let bits = log2_floor(n).wrapping_sub(if n >= 1 << 19 { 3 } else { 2 }).clamp(10, 16);
    ws.tables.resize(2 << bits);
    ws.tables.fill_with_zeros();
    let t4 = ws.tables.mut_ptr();
    let f = Fast {
        base,
        end: base.add(n as usize),
        before: before.min(MAX_DISTANCE as usize) as u32,
        t4,
        t8: t4.add(1 << bits),
        bits,
        literal: average_price(base, n),
    };
    let mut hints = Hints { all: hints, next: 0 };
    let out = &mut ws.sequences;
    out.clear();
    let mut rep = [1, 1];
    let (mut i, mut done) = (0u32, 0u32);
    let last = n.saturating_sub(16);
    while i < last {
        let mut m = f.best_at(i, rep, &mut hints);
        if m.gain <= 0 {
            i += 1 + ((i - done) >> 7); // nothing for a while: look less often
            continue;
        }
        while i + 1 < last && m.len < 64 {
            let next = f.best_at(i + 1, rep, &mut hints);
            if next.gain <= m.gain {
                break;
            }
            m = next;
            i += 1;
        }
        out.add(Sequence { literals: i - done, length: m.len, distance: m.distance });
        if m.distance != rep[0] {
            rep = [m.distance, rep[0]];
        }
        let stop = i + m.len;
        // the beginning is in the tables already; add some of the rest
        if stop < last {
            let mut k = i + 2;
            while k < stop {
                f.insert(k);
                k += 3;
            }
            f.insert(stop - 1);
        }
        i = stop;
        done = stop;
    }
    sink.take(out);
    n - done
}

/// What a literal costs on average, from the block's byte statistics; the models do better than that.
unsafe fn average_price(base: *const u8, n: u32) -> i32 {
    let mut count = [0u32; 256];
    let stride = if n > 1 << 17 { 3 } else { 1 };
    let mut total = 0u32;
    let mut i = 0;
    while i < n as usize {
        count[usize::from(*base.add(i))] += 1;
        total += 1;
        i += stride;
    }
    let all = log2_16(total);
    let sum: u64 = count.iter().map(|c| u64::from(*c) * u64::from(all.wrapping_sub(log2_16((*c).max(1))))).sum();
    (sum * 7 / 8 / u64::from(total.max(1))).max(u64::from(BIT)) as i32
}

impl Fast {
    #[inline(always)]
    fn place4(self, v: u64) -> usize {
        ((v as u32).wrapping_mul(0x9E37_79B1) >> (32 - self.bits)) as usize
    }
    #[inline(always)]
    fn place8(self, v: u64) -> usize {
        (v.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - self.bits)) as usize
    }
    #[inline(always)]
    unsafe fn insert(self, i: u32) {
        let v = load::<u64>(self.base.add(i as usize));
        *self.t4.add(self.place4(v)) = i + 1;
        *self.t8.add(self.place8(v)) = i + 1;
    }
    /// Tries the bytes `d` before p, of which `x` says how the first eight differ, for a match that costs `price`.
    #[inline(always)]
    unsafe fn consider(self, best: &mut Match, p: *const u8, x: u64, d: u32, price: u32) {
        let len = if x != 0 { x.trailing_zeros() >> 3 } else { common_length(p.sub(d as usize), p, self.end) };
        let gain = len as i32 * self.literal - price as i32;
        if gain > best.gain {
            *best = Match { gain, len, distance: d };
        }
    }

    #[inline(always)]
    unsafe fn best_at(self, i: u32, rep: [u32; 2], hints: &mut Hints) -> Match {
        let p = self.base.add(i as usize);
        let v = load::<u64>(p);
        let differ = |d: u32| load::<u64>(p.sub(d as usize)) ^ v;
        let price = |d: u32| 7 * BIT + log2_floor(d) * BIT;
        let mut best = Match::default();
        for r in 0..2 {
            let d = rep[r as usize];
            if unlikely(d > i + self.before) {
                continue;
            }
            let x = differ(d);
            if x & 0xff_ffff == 0 {
                self.consider(&mut best, p, x, d, 5 * BIT + r * BIT);
            }
        }
        let (e8, e4) = (self.t8.add(self.place8(v)), self.t4.add(self.place4(v)));
        let (c8, c4) = (*e8, *e4);
        *e8 = i + 1;
        *e4 = i + 1;
        if c8 != 0 && c8 <= i {
            let d = i + 1 - c8;
            let x = differ(d);
            if x & 0xffff_ffff == 0 {
                self.consider(&mut best, p, x, d, price(d));
            }
        }
        if c4 != 0 && c4 <= i && c4 != c8 {
            let d = i + 1 - c4;
            let x = differ(d);
            if x & 0xffff_ffff == 0 {
                self.consider(&mut best, p, x, d, price(d));
            }
        }
        while hints.next < hints.all.len() && hints.all[hints.next].at < i {
            hints.next += 1;
        }
        if let Some(hint) = hints.all.get(hints.next)
            && unlikely(hint.at - i < 16)
        {
            let d = hint.distance;
            if d <= self.before + i {
                self.consider(&mut best, p, 0, d, price(d));
            }
        }
        best
    }
}

/// Puts matches from far away between those that the quick search has found in the block, wherever that saves something.
struct Weaver<'a> {
    base: *const u8,
    n: u32,
    before: u32,
    hints: &'a [FarMatch],
    /// What a literal costs.
    literal: u32,
    /// Everything up to here has gone out.
    at: u32,
    /// Where the next sequence of the quick search begins. That is before `at` if a far match goes beyond it.
    quick: u32,
}
impl Weaver<'_> {
    /// What is left of a match that is cut has to be as long as this.
    const LEAST: u32 = 4;
    fn price(distance: u32) -> u32 {
        7 * BIT + log2_16(distance)
    }
    /// The next sequence of the quick search, or what is left of it.
    fn put(&mut self, s: &Sequence, out: &mut Vec<Sequence>) {
        let begin = self.quick + s.literals;
        self.quick = begin + s.length;
        self.put_match(begin, self.quick, s.distance, out);
    }
    /// If there is not enough left of a match, its bytes become literals of the next one.
    fn put_match(&mut self, begin: u32, end: u32, distance: u32, out: &mut Vec<Sequence>) {
        let from = begin.max(self.at);
        if end <= self.at || (from != begin && end - from < Self::LEAST) {
            return;
        }
        out.add(Sequence { literals: from - self.at, length: end - from, distance });
        self.at = end;
    }
    /// How many bytes before both places are the same, no more than `most`.
    unsafe fn same_before(&self, at: u32, distance: u32, most: u32) -> u32 {
        let p = self.base.add(at as usize);
        let same = |k: u32| *p.sub(k as usize) == *p.sub((k + distance) as usize);
        (1..=most).take_while(|&k| same(k)).count() as u32
    }
    /// `list`: the sequences of a segment that ends at `stop`.
    unsafe fn weave(&mut self, list: &[Sequence], stop: u32, out: &mut Vec<Sequence>) {
        let mut rest = list;
        while let Some((h, more)) = self.hints.split_first().filter(|(h, _)| h.at < stop) {
            self.hints = more;
            if h.at < self.at || h.distance > self.before + h.at {
                continue;
            }
            while let Some((s, more)) = rest.split_first()
                && self.quick + s.literals + s.length + HINT_REACH <= h.at
            {
                self.put(s, out);
                rest = more;
            }
            // the sequence with this place, and where it begins
            let (mut i, mut begin) = (0, self.quick);
            while let Some(s) = rest.get(i)
                && begin + s.literals + s.length <= h.at
            {
                begin += s.literals + s.length;
                i += 1;
            }
            // a long match nearby most likely has the same bytes
            if let Some(s) = rest.get(i)
                && begin + s.literals <= h.at
                && begin + s.literals + s.length >= h.at + HINT_REACH
            {
                continue;
            }
            let p = self.base.add(h.at as usize);
            let ahead = common_length(p.sub(h.distance as usize), p, self.base.add(self.n as usize));
            if ahead < 8 {
                continue; // an unlucky hash
            }
            let back = self.same_before(h.at, h.distance, HINT_REACH.min(h.at - self.at));
            let (from, to) = (h.at - back, h.at + ahead);
            // what those bytes cost so far, and what is left of the match at the end
            let (mut old, mut left) = (0, 0);
            let (mut k, mut begin) = (0, self.quick);
            let literals = |a: u32, b: u32| self.literal * b.min(to).saturating_sub(a.max(from));
            while let Some(s) = rest.get(k)
                && begin < to
            {
                let (first, end) = (begin + s.literals, begin + s.literals + s.length);
                old += literals(begin, first);
                if first >= from && first < to {
                    old += Self::price(s.distance);
                }
                if first < to && end > to {
                    let n = end - to;
                    left = if n < Self::LEAST { n * self.literal } else { Self::price(s.distance) };
                }
                begin = end;
                k += 1;
            }
            // Behind the last sequence there are literals, or nobody knows yet what comes in the next segment: about half of that.
            old += literals(begin, to) / 2;
            if old <= Self::price(h.distance) + left + 4 * BIT {
                continue;
            }
            while let Some((s, more)) = rest.split_first()
                && self.quick + s.literals + s.length <= from
            {
                self.put(s, out);
                rest = more;
            }
            // the front of the one that is cut
            if let Some(s) = rest.first() {
                let first = (self.quick + s.literals).max(self.at);
                if first + Self::LEAST <= from {
                    self.put_match(first, from, s.distance, out);
                }
            }
            self.put_match(from, to, h.distance, out);
            while let Some((s, more)) = rest.split_first()
                && self.quick + s.literals + s.length <= to
            {
                self.quick += s.literals + s.length;
                rest = more;
            }
        }
        rest.iter().for_each(|s| self.put(s, out));
    }
}

/// The search of the quick codec, segment by segment.
unsafe fn parse_quickly(
    base: *const u8, n: usize, before: usize, hints: &[FarMatch], sink: &mut dyn SequenceSink, ws: &mut Parsing,
) -> u32 {
    // Twice as many entries as the quick codec has: that saves 1 % and still fits the L2 cache.
    type OurFinder = Finder<16, 16>;
    ws.tables.resize(OurFinder::ENTRIES);
    // a match covers at least two bytes
    ws.search.resize((quick::SEGMENT / 2 + 1) * size_of::<Sequence>());
    struct Found {
        next: *mut Sequence,
        waiting: u32, // literals from the segment before
    }
    impl Sink for Found {
        #[inline(always)]
        unsafe fn add(&mut self, _: *const u8, literals: u32, length: u32, distance: u32, _: u32) {
            self.next.write(Sequence { literals: literals + self.waiting, length, distance });
            self.next = self.next.add(1);
            self.waiting = 0;
        }
        unsafe fn add_literals(&mut self, _: *const u8, n: usize) {
            self.waiting += n as u32;
        }
    }
    let first: *mut Sequence = ws.search.mut_ptr().cast();
    let mut found = Found { next: first, waiting: 0 };
    let mut finder = OurFinder::new(base, ws.tables.mut_ptr());
    let mut weaver = Weaver {
        base,
        n: n as u32,
        before: before.min(MAX_DISTANCE as usize) as u32,
        hints,
        literal: if hints.is_empty() { 0 } else { average_price(base, n as u32) as u32 },
        at: 0,
        quick: 0,
    };
    for begin in (0..n).step_by(quick::SEGMENT) {
        let end = n.min(begin + quick::SEGMENT);
        search(&mut finder, begin, end, &mut found);
        let list = core::slice::from_raw_parts(first, found.next.offset_from(first) as usize);
        if hints.is_empty() {
            sink.take(list);
        } else {
            ws.sequences.clear();
            weaver.weave(list, end as u32, &mut ws.sequences);
            sink.take(&ws.sequences);
        }
        found.next = first;
    }
    if hints.is_empty() { found.waiting } else { n as u32 - weaver.at }
}

/// The table of prices gets what every byte would cost as a literal after every other one, in 1/16 bit, by the two
/// bytes as they lie in memory: this makes a first estimate, and the sink improves on it as it goes.
pub unsafe fn estimate_literal_prices(p: *const u8, n: usize, price: *mut u8, pairs: &mut crate::base::Buffer<u32>) {
    pairs.resize(65536);
    pairs.fill_with_zeros();
    let count = pairs.mut_ptr();
    let mut i = 1;
    while i < n {
        *count.add(usize::from(load::<u16>(p.add(i - 1)))) += 1; // a sample will do
        i += 3;
    }
    // columns of the table are what follows a byte: sum them up
    let count = &pairs[..];
    let mut sums = [0u32; 256];
    for row in count.chunks_exact(256) {
        for (s, c) in sums.iter_mut().zip(row) {
            *s += c;
        }
    }
    let totals = sums.map(|s| log2_16(s * 32 + 256));
    for (b, row) in count.chunks_exact(256).enumerate() {
        for a in 0..256 {
            let cost = totals[a].wrapping_sub(log2_16(row[a] * 32 + 1)).wrapping_mul(5) / 8 + 5 * BIT / 2;
            *price.add(b << 8 | a) = cost.min(12 * BIT) as u8;
        }
    }
}

/// Splits [base, base + n) into literals and matches. `before` bytes precede it. Returns the number of literals after
/// the last match. `prices`: of literals, shared with the sink, if the parser wants any.
pub(super) unsafe fn parse(
    base: *const u8, n: u32, before: usize, hints: &[FarMatch], effort: Effort, sink: &mut dyn SequenceSink,
    prices: *mut u8, ws: &mut Parsing,
) -> u32 {
    if effort == Effort::Quick && n as usize <= quick::MAX_BLOCK {
        return parse_quickly(base, n as usize, before, hints, sink, ws);
    }
    if effort <= Effort::Fast {
        return parse_fast(base, n, before, hints, sink, ws);
    }
    optimal::parse(base, n, before, hints, effort, sink, prices, ws)
}
