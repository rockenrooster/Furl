//! Entropy coding of LZ sequences and literals.
use core::arch::x86_64::*;

use super::models::*;
use super::parse::{BIT, SequenceSink, log2_16, parse};
use super::{Effort, FarMatch, Parsing, Sequence, Workspace, bound};
use crate::base::heap::Roomy;
use crate::base::{Buffer, SLACK, likely, load, log2_floor, store, unlikely};
use crate::codec::cdf::{Cdf16, Coded, Collector, FLOOR, Models, PROB_ONE, RansReader, WEIGHT_SUM, ramp};

unsafe fn models_in(models: &mut Buffer<Cdf16>) -> *mut LzModels {
    models.resize(LzModels::COUNT);
    let m: *mut LzModels = models.mut_ptr().cast();
    (*m).reset();
    m
}

/// What both sides keep track of between sequences.
#[derive(Clone, Copy)]
struct History {
    rep: [u32; 4], // the last distances
    last_kind: u32,
    last_run: u32, // as a size class
    last_len: u32, // size class and length step
    last_step: u32,
}
impl History {
    fn new() -> Self {
        Self { rep: [1; 4], last_kind: 0, last_run: 0, last_len: 0, last_step: 0 }
    }
    /// kind: 0 for a new distance, else which of the last ones, counted from 1
    #[inline(always)]
    fn add(&mut self, kind: u32, run: u32, len: u32, distance: u32) {
        let [a, b, c, d] = self.rep;
        self.rep = [
            distance,
            if kind == 1 { b } else { a },
            if kind == 0 || kind > 2 { b } else { c },
            if kind == 0 || kind > 3 { c } else { d },
        ];
        self.last_kind = kind;
        self.last_run = size_class(run);
        self.last_len = size_class(len);
        self.last_step = length_step(len);
    }
}

/// Copies exactly len bytes: what follows the copy is already in place.
#[inline(always)]
unsafe fn copy_exact(to: *mut u8, distance: usize, len: usize) {
    let from = to.sub(distance);
    if likely(distance >= 16) {
        if len >= 16 {
            let mut k = 0;
            while k + 16 <= len {
                store(to.add(k), load::<__m128i>(from.add(k)));
                k += 16;
            }
            store(to.add(len - 16), load::<__m128i>(from.add(len - 16)));
            return;
        }
        if len >= 8 {
            let (a, b): (u64, u64) = (load(from), load(from.add(len - 8)));
            store(to, a);
            store(to.add(len - 8), b);
            return;
        }
        if len >= 4 {
            let (a, b): (u32, u32) = (load(from), load(from.add(len - 4)));
            store(to, a);
            store(to.add(len - 4), b);
            return;
        }
    }
    for k in 0..len {
        *to.add(k) = *from.add(k);
    }
}

// ---- encoder
//
// All symbols are known in advance, so they need not be coded in the order in which the decoder wants them. Tokens and
// literals get loops of their own, which spares the processor a wrong guess at the end of every literal run. What a
// loop produces goes to the place in the segment where it belongs.

/// What the probability floor adds to the two mixed borders of a symbol. The upper one of the last symbol is not in the
/// models: it is 32768.
static BORDER_FLOOR: [u32; 16] = {
    let mut t = [0; 16];
    let mut s = 0;
    while s < 16 {
        t[s as usize] = s * FLOOR | (if s == 15 { PROB_ONE } else { (s + 1) * FLOOR }) << 16;
        s += 1;
    }
    t
};

/// Start and frequency of a symbol.
#[inline(always)]
unsafe fn interval(mixed: __m128i, s: u32) -> (u32, u32) {
    let r = (_mm_cvtsi128_si32(mixed) as u32).wrapping_add(*BORDER_FLOOR.get_unchecked(s as usize));
    let start = r & 0xffff;
    (start, (r >> 16) - start)
}
#[inline(always)]
unsafe fn scaled(v: __m128i) -> __m128i {
    _mm_mulhi_epu16(v, _mm_set1_epi16(WEIGHT_SUM as i16))
}

/// The literals of a segment: position in the block and place in the run (up to 3, from bit 24 on), the byte expected
/// there, and where their symbols go.
#[derive(Clone, Copy)]
struct LiteralList {
    at: *const u32,
    expected: *const u8,
    event: *const u16,
}

#[derive(Clone, Copy)]
struct EncoderWeights {
    w: __m128i,
    f: __m128,
}
impl EncoderWeights {
    #[inline(always)]
    unsafe fn new(x: __m128) -> Self {
        let q = factors(x);
        Self { w: _mm_unpacklo_epi16(q, q), f: x }
    }
}

/// What a symbol costs in 1/16 bit, by the upper ten bits of its frequency.
static COST: [u8; 1024] = {
    let mut t = [0; 1024];
    let mut i = 0;
    while i < 1024 {
        t[i as usize] = (15 * BIT - log2_16(i * 32 + 16)) as u8;
        i += 1;
    }
    t
};

/// Codes literals [begin, end) of the list. `count` is the number of the first one in the block. The prices of the
/// parser move towards what the literals really cost, if it has any.
#[inline(never)]
unsafe fn code_literals<const PRICED: bool>(
    m: *mut LiteralModels, weights: &mut [EncoderWeights; 4], known: *const u8, list: LiteralList, begin: usize,
    end: usize, mut count: u32, step: u32, stride: usize, events: *mut Coded, prices: *mut u8,
) {
    let (move_expected, mover) = (Mover::new(expected_rate(step)), Mover::new(literal_rate(step)));
    let (expected_high, expected_low): (*mut Cdf16, *mut Cdf16) =
        ((&raw mut (*m).expected_high).cast(), (&raw mut (*m).expected_low).cast());
    let (before_high, before_low): (*mut Cdf16, *mut Cdf16) =
        ((&raw mut (*m).before_high).cast(), (&raw mut (*m).before_low).cast());
    let (above_high, above_low): (*mut Cdf16, *mut Cdf16) =
        ((&raw mut (*m).above_high).cast(), (&raw mut (*m).above_low).cast());
    let weights = weights.as_mut_ptr();
    for i in begin..end {
        let at = *list.at.add(i);
        let (place, al) = (at >> 24, at & 3);
        let p = known.add((at & 0xff_ffff) as usize);
        let byte = u32::from(*p);
        let before = u32::from(*p.sub(1));
        let above = u32::from(*p.sub(stride));
        let expected = u32::from(*list.expected.add(i));
        let (hi, lo) = (byte >> 4, byte & 15);
        let to = events.add(usize::from(*list.event.add(i)));
        count = count.wrapping_add(1);
        let learn = count % WEIGHT_EVERY == 0;
        let nibble = |state: usize, a: *mut Cdf16, b: *mut Cdf16, c: *mut Cdf16, w: *mut EncoderWeights, s: u32| {
            let x = borders(a, b, c, s);
            let mut y = _mm_mulhi_epu16(x, (*w).w);
            y = _mm_add_epi16(y, _mm_unpackhi_epi64(y, y));
            y = _mm_add_epi16(y, _mm_shuffle_epi32::<1>(y));
            let (start, freq) = interval(y, s);
            *to.add(state) = Coded::new(start, freq, state);
            if unlikely(learn) {
                *w = EncoderWeights::new(learned((*w).f, x, s));
            }
            move_expected.learn(a, s);
            mover.learn(b, s);
            mover.learn(c, s);
            if PRICED { i32::from(*COST.get_unchecked((freq >> 5) as usize)) } else { 0 }
        };
        let first = u32::from(place == 0);
        let upper = nibble(
            HIGH,
            expected_high.add((place << 4 | expected >> 4) as usize),
            before_high.add(before as usize),
            above_high.add((al << 4 | above >> 4) as usize),
            weights.add(first as usize),
            hi,
        );
        let fits = expected >> 4 == hi;
        let expected_context = if fits { 32 | (expected & 15) } else { hi };
        let above_context = if above >> 4 == hi { 16 | (above & 15) } else { hi };
        let cost = upper
            + nibble(
                LOW,
                expected_low.add((first << 6 | expected_context) as usize),
                before_low.add((hi << 4 | before >> 4) as usize),
                above_low.add((al << 5 | above_context) as usize),
                weights.add(2 + usize::from(fits)),
                lo,
            );
        if PRICED {
            let price = prices.add((before | byte << 8) as usize);
            *price = (i32::from(*price) + ((cost - i32::from(*price)) >> 2)).clamp(0, 255) as u8;
        }
    }
}

/// The distance at which bytes agree with the literals most often, whole or in their upper half.
unsafe fn choose_stride(known: *const u8, at: *const u32, n: usize) -> usize {
    const { assert!(MAX_STRIDE == 32) };
    let mut sums = [0u16; 32];
    let every = if n > 8192 { 3 } else { 1 };
    let upper = _mm256_set1_epi8(0xf0u8 as i8);
    let mut i = 0;
    while i < n {
        let mut score = _mm256_setzero_si256();
        let stop = n.min(i + 80 * every);
        while i < stop {
            let p = known.add((*at.add(i) & 0xff_ffff) as usize);
            let x = _mm256_xor_si256(load(p.sub(32)), _mm256_set1_epi8(*p as i8));
            let same = _mm256_cmpeq_epi8(x, _mm256_setzero_si256());
            let close = _mm256_cmpeq_epi8(_mm256_and_si256(x, upper), _mm256_setzero_si256());
            score = _mm256_sub_epi8(score, _mm256_add_epi8(_mm256_add_epi8(same, same), close));
            i += every;
        }
        let s: [u8; 32] = core::mem::transmute(score);
        for k in 0..32 {
            sums[k] = sums[k].wrapping_add(u16::from(s[k]));
        }
    }
    let mut best = 31;
    for k in (0..31).rev() {
        if sums[k] > sums[best] {
            best = k;
        }
    }
    32 - best
}

struct BlockEncoder {
    data: *const u8,
    n: usize,
    known: *mut u8,
    m: *mut LzModels,
    weights: [EncoderWeights; 4], // high nibble: later in the run or first; low: expected byte does not fit or does
    events: *mut Coded,
    next: *mut Coded,
    stream_end: *mut u8,
    lit_at: *mut u32,
    lit_event: *mut u16,
    lit_expected: *mut u8,
    mover: Mover,
    out: *mut u8, // null once something did not fit
    out_end: *mut u8,
    prices: *mut u8, // those of the parser, to be kept up to date; null if it has none
    literals: usize, // in this segment
    sequences: usize,
    pos: usize,
    seen: usize,
    holes: bool, // something was copied from before the block
    hist: History,
    literal_count: u32,
    literal_step: u32,
    sequence_count: u32,
    token_step: u32,
}

impl SequenceSink for BlockEncoder {
    unsafe fn take(&mut self, sequences: &[Sequence]) {
        for s in sequences {
            let mut left = s.literals as usize;
            // a run that does not fit is cut, unless it is short
            loop {
                let room = self.room();
                if 2 * left + SEQUENCE_EVENTS <= room {
                    break;
                }
                let tail = if left > SEGMENT_EVENTS / 8 { left.min(room / 2) } else { 0 };
                if tail != 0 {
                    self.add_literals(tail);
                }
                left -= tail;
                self.close(tail);
            }
            self.sequence(left as u32, s.length, s.distance);
        }
    }
}
impl BlockEncoder {
    #[inline(always)]
    unsafe fn room(&self) -> usize {
        SEGMENT_EVENTS - self.next.offset_from(self.events) as usize
    }
    /// Codes the literals at the end of the block. Returns the end of the output, or null when it does not fit.
    unsafe fn finish(&mut self, mut left: usize) -> *mut u8 {
        while left != 0 || self.next != self.events {
            let tail = left.min(self.room() / 2);
            if tail != 0 {
                self.add_literals(tail);
            }
            left -= tail;
            self.close(tail);
        }
        self.out
    }

    /// The first `end` bytes as the decoder of phase 1 sees them, apart from copies from before the block, which are
    /// cleared as they come.
    #[inline(always)]
    unsafe fn reveal(&mut self, end: usize) {
        while self.seen < end {
            let step = (self.n - self.seen).min(4096);
            core::ptr::copy_nonoverlapping(self.data.add(self.seen), self.known.add(self.seen), step);
            self.seen += step;
        }
    }

    /// Lists the next literals.
    #[inline(always)]
    unsafe fn add_literals(&mut self, run: usize) {
        self.reveal(self.pos + run);
        let at = self.lit_at.add(self.literals);
        let event = self.lit_event.add(self.literals);
        let expected = self.lit_expected.add(self.literals);
        let first = self.next.offset_from(self.events) as usize;
        let rep = self.hist.rep[0] as usize;
        let none = rep > self.pos;
        let from = self.known.add(self.pos).sub(if none { 0 } else { rep });
        const LATER: i32 = 3 << 24;
        let mut places =
            _mm256_setr_epi32(0, 1 | 1 << 24, 2 | 2 << 24, 3 | LATER, 4 | LATER, 5 | LATER, 6 | LATER, 7 | LATER);
        let mut k = 0;
        while k < run {
            store(at.add(k).cast(), _mm256_add_epi32(places, _mm256_set1_epi32((self.pos + k) as i32)));
            places =
                _mm256_setr_epi32(LATER, 1 | LATER, 2 | LATER, 3 | LATER, 4 | LATER, 5 | LATER, 6 | LATER, 7 | LATER);
            let events =
                _mm_add_epi16(_mm_setr_epi16(0, 2, 4, 6, 8, 10, 12, 14), _mm_set1_epi16((first + 2 * k) as i16));
            store(event.add(k).cast(), events);
            let expected_word = if none || self.pos + k < rep {
                0
            } else {
                let start = self.pos + k - rep;
                if start + 8 <= self.seen {
                    load::<u64>(from.add(k))
                } else if start < self.seen {
                    let mut buf = [0u8; 8];
                    let avail = self.seen - start;
                    core::ptr::copy_nonoverlapping(from.add(k), buf.as_mut_ptr(), avail);
                    u64::from_le_bytes(buf)
                } else {
                    0
                }
            };
            store(expected.add(k), expected_word);
            k += 8;
        }
        self.literals += run;
        self.next = self.next.add(2 * run);
        self.pos += run;
    }

    #[inline(always)]
    unsafe fn code(&mut self, state: usize, mixed: __m128i, s: u32) {
        let (start, freq) = interval(scaled(mixed), s);
        self.next.write(Coded::new(start, freq, state));
        self.next = self.next.add(1);
    }
    /// A symbol predicted by the average of two models, or by one.
    #[inline(always)]
    unsafe fn put(&mut self, state: usize, a: *mut Cdf16, b: *mut Cdf16, s: u32) {
        let at = |m: *mut Cdf16| _mm_cvtsi32_si128(load::<i32>(m.cast::<u8>().add(2 * s as usize)));
        self.code(state, _mm_avg_epu16(at(a), at(b)), s);
        self.mover.learn(a, s);
        self.mover.learn(b, s);
    }
    #[inline(always)]
    unsafe fn put_alone(&mut self, state: usize, m: *mut Cdf16, s: u32) {
        self.code(state, _mm_cvtsi32_si128(load::<i32>(m.cast::<u8>().add(2 * s as usize))), s);
        self.mover.learn(m, s);
    }
    #[inline(always)]
    unsafe fn raw(&mut self, v: u32, n: u32) {
        self.next.write(Coded::raw(v, n, TOKEN_B));
        self.next = self.next.add(1);
    }
    /// Value of at least 15 beyond a table.
    unsafe fn exceed(&mut self, model: *mut Cdf16, v: u32) {
        let g = log2_floor(v + 1);
        let low = g.min(12);
        self.put_alone(TOKEN_A, model, g.min(15));
        if g >= 15 {
            self.raw(g - 15, 4);
        }
        let rest = v + 1 - (1 << g);
        if g > 12 {
            self.raw(rest >> 12, g - 12);
        }
        self.raw(rest & ((1 << low) - 1), low);
    }

    unsafe fn sequence(&mut self, run: u32, len: u32, distance: u32) {
        if unlikely(self.sequence_count >= SCHEDULE[self.token_step as usize + 1]) {
            self.token_step += 1;
            self.mover = Mover::new(token_rate(self.token_step));
        }
        self.sequence_count += 1;
        self.sequences += 1;
        let t = &raw mut (*self.m).tok;
        macro_rules! model {
            ($table:ident, $i:expr) => {
                (&raw mut (*t).$table).cast::<Cdf16>().add($i as usize)
            };
        }
        let h = self.hist;
        let mut kind = 0;
        for k in (0..4).rev() {
            if h.rep[k] == distance {
                kind = k as u32 + 1;
            }
        }
        let shown = kind.min(3);
        let al = self.pos as u32 & 3;
        let (a, b) = (model!(head_length, h.last_step * 8 + h.last_run), model!(head_kind, h.last_kind * 4 + al));
        self.put(TOKEN_A, a, b, run.min(3) << 2 | shown);
        if run >= 3 {
            let s = (run - 3).min(15);
            let (a, b) = (model!(run_length, h.last_len * 4 + shown), model!(run_run, h.last_run * 4 + al));
            self.put(TOKEN_B, a, b, s);
            if unlikely(s == 15) {
                self.exceed(model!(more, 0), run - 18);
            }
        }
        if run != 0 {
            self.add_literals(run as usize);
        }
        let length = len as usize;
        self.reveal(self.pos + length);
        let here = self.pos as u32 & 3;
        if shown == 3 {
            self.put_alone(TOKEN_B, model!(older, 0), kind - 3);
        }
        {
            let repeats = kind.min(2);
            let s = (len - MIN_MATCH).min(15);
            let (a, b) = (
                model!(len_length, (repeats * 8 + h.last_len) * 4 + here),
                model!(len_run, (repeats * 8 + size_class(run)) * 4 + here),
            );
            self.put(TOKEN_A, a, b, s);
            if unlikely(s == 15) {
                self.exceed(model!(more, 1 + u32::from(kind > 0)), len - MIN_MATCH - 15);
            }
        }
        if kind == 0 {
            self.code_distance(distance, len);
        }
        let to = self.known.add(self.pos);
        if unlikely(distance as usize > self.pos) {
            core::ptr::write_bytes(to, 0, length);
            self.holes = true;
        } else if self.holes {
            copy_exact(to, distance as usize, length); // may be a copy of something unknown
        }
        self.pos += length;
        self.hist.add(kind, run, len, distance);
    }

    #[inline(always)]
    unsafe fn code_distance(&mut self, distance: u32, len: u32) {
        let t = &raw mut (*self.m).tok;
        macro_rules! model {
            ($table:ident, $i:expr) => {
                (&raw mut (*t).$table).cast::<Cdf16>().add($i as usize)
            };
        }
        let lc = length_class(len);
        let (slot, bits) = slot_of(distance - 1);
        let top = slot >> 2;
        let rest = if slot < 4 { 0 } else { distance - 1 - ((2 | (slot & 1)) << bits) };
        self.put(TOKEN_B, model!(slot_class, lc), model!(slot_length, len.min(16) + u32::from(len > 32)), top);
        // two slot bits and the first two extra bits
        let early = bits.min(2);
        let fine = (slot & 3) << 2 | (rest >> (bits - early)) << (2 - early);
        self.put(TOKEN_A, model!(fine_slot, top), model!(fine_class, top * 8 + lc), fine);
        let left = bits - early;
        let low = rest & ((1 << left) - 1);
        let place = self.pos as u32;
        if left >= 4 {
            let mut mid = left - 4;
            if unlikely(mid > 15) {
                self.raw(low >> 19, mid - 15);
                mid = 15;
            }
            if mid != 0 {
                self.raw(low >> 4 & ((1 << mid) - 1), mid);
            }
            self.put(TOKEN_B, model!(align_class, lc), model!(align_place, place & 7), low & 15);
        } else if left != 0 {
            self.put_alone(TOKEN_B, model!(rest, left * 4 + (place & 3)), low);
        }
    }

    /// Codes the literals of the segment, writes it and begins the next one. `tail` literals follow its last sequence.
    unsafe fn close(&mut self, tail: usize) {
        let stride = choose_stride(self.known, self.lit_at, self.literals);
        let list = LiteralList { at: self.lit_at, expected: self.lit_expected, event: self.lit_event };
        let mut i = 0;
        while i < self.literals {
            while self.literal_count >= SCHEDULE[self.literal_step as usize + 1] {
                self.literal_step += 1;
            }
            let until = SCHEDULE[self.literal_step as usize + 1] - self.literal_count;
            let stop = i + (self.literals - i).min(until as usize);
            let code = if self.prices.is_null() { code_literals::<false> } else { code_literals::<true> };
            code(
                &raw mut (*self.m).lit,
                &mut self.weights,
                self.known,
                list,
                i,
                stop,
                self.literal_count,
                self.literal_step,
                stride,
                self.events,
                self.prices,
            );
            self.literal_count += (stop - i) as u32;
            i = stop;
        }
        let first = Collector::<STATES>::write(self.events, self.next, self.stream_end);
        let size = self.stream_end.offset_from(first) as usize;
        if !self.out.is_null() && self.out_end.offset_from(self.out) as usize >= size + SEGMENT_HEAD {
            let out = self.out;
            store(out, size as u32);
            store(out.add(3), self.sequences as u16);
            store(out.add(5), tail as u16);
            *out.add(7) = stride as u8;
            core::ptr::copy_nonoverlapping(first, out.add(SEGMENT_HEAD), size);
            self.out = out.add(SEGMENT_HEAD + size);
        } else {
            self.out = core::ptr::null_mut();
        }
        self.next = self.events;
        self.literals = 0;
        self.sequences = 0;
    }
}

// ---- decoder

/// Copies within the block. May write past the copy but not past `limit`.
#[inline(always)]
unsafe fn copy_match(to: *mut u8, distance: usize, len: usize, limit: *mut u8) {
    let from = to.sub(distance);
    if likely(distance >= 16 && limit.offset_from(to) as usize >= len + 16) {
        let mut k = 0;
        while k < len {
            store(to.add(k), load::<__m128i>(from.add(k)));
            k += 16;
        }
        return;
    }
    for k in 0..len {
        *to.add(k) = *from.add(k);
    }
}

#[derive(Clone, Copy)]
struct DecoderWeights {
    w: [__m256i; 3],
    f: __m128,
}
impl DecoderWeights {
    #[inline(always)]
    unsafe fn new(x: __m128) -> Self {
        let q = factors(x);
        let w = [
            _mm256_broadcastw_epi16(q),
            _mm256_broadcastw_epi16(_mm_srli_si128::<2>(q)),
            _mm256_broadcastw_epi16(_mm_srli_si128::<4>(q)),
        ];
        Self { w, f: x }
    }
}

struct Decoder {
    lit: *mut LiteralModels,
    known: *mut u8,
    p: *mut u8,
    h: History,
    weights: [DecoderWeights; 4],
    literal_count: u32,
    literal_step: u32,
    move_token: Mover,
    move_expected: Mover,
    move_literal: Mover,
    source: RansReader<STATES>,
}
impl Decoder {
    /// `run` has been checked against the room in the block.
    #[inline(always)]
    unsafe fn literals(&mut self, mut run: u32, stride: usize) -> bool {
        static NOTHING: u8 = 0;
        let m = self.lit;
        let (expected_high, expected_low): (*mut Cdf16, *mut Cdf16) =
            ((&raw mut (*m).expected_high).cast(), (&raw mut (*m).expected_low).cast());
        let (before_high, before_low): (*mut Cdf16, *mut Cdf16) =
            ((&raw mut (*m).before_high).cast(), (&raw mut (*m).before_low).cast());
        let (above_high, above_low): (*mut Cdf16, *mut Cdf16) =
            ((&raw mut (*m).above_high).cast(), (&raw mut (*m).above_low).cast());
        let floor = ramp();
        let mut p = self.p;
        let rep = self.h.rep[0] as usize;
        let done = p.offset_from(self.known) as usize;
        let step = usize::from(rep <= done);
        let mut expect: *const u8 = if step != 0 { p.sub(rep) } else { &raw const NOTHING };
        let mut place = 0u32;
        let mut before = u32::from(*p.sub(1));
        let mut al = done as u32 & 3;
        while run != 0 {
            if unlikely(self.literal_count >= SCHEDULE[self.literal_step as usize + 1]) {
                self.literal_step += 1;
                self.move_expected = Mover::new(expected_rate(self.literal_step));
                self.move_literal = Mover::new(literal_rate(self.literal_step));
            }
            let piece = run.min(SCHEDULE[self.literal_step as usize + 1] - self.literal_count);
            run -= piece;
            let (move_expected, move_literal) = (self.move_expected, self.move_literal);
            let stop = p.add(piece as usize);
            while p != stop {
                let expected = u32::from(*expect);
                let above = u32::from(*p.sub(stride));
                expect = expect.add(step);
                self.literal_count += 1;
                let learn = self.literal_count % WEIGHT_EVERY == 0;
                macro_rules! nibble {
                    ($state:expr, $a:expr, $b:expr, $c:expr, $w:expr) => {{
                        let (a, b, c) = ($a, $b, $c);
                        let w: *mut DecoderWeights = self.weights.as_mut_ptr().add($w);
                        let sum = _mm256_add_epi16(
                            _mm256_add_epi16(
                                _mm256_mulhi_epu16((*a).vec(), (*w).w[0]),
                                _mm256_mulhi_epu16((*b).vec(), (*w).w[1]),
                            ),
                            _mm256_add_epi16(_mm256_mulhi_epu16((*c).vec(), (*w).w[2]), floor),
                        );
                        let s = self.source.decode_in($state, sum);
                        if unlikely(learn) {
                            *w = DecoderWeights::new(learned((*w).f, borders(a, b, c, s), s));
                        }
                        move_expected.learn(a, s);
                        move_literal.learn(b, s);
                        move_literal.learn(c, s);
                        s
                    }};
                }
                let first = u32::from(place == 0);
                let hi = nibble!(
                    HIGH,
                    expected_high.add((place << 4 | expected >> 4) as usize),
                    before_high.add(before as usize),
                    above_high.add((al << 4 | above >> 4) as usize),
                    first as usize
                );
                let fits = expected >> 4 == hi;
                let expected_context = if fits { 32 | (expected & 15) } else { hi };
                let above_context = if above >> 4 == hi { 16 | (above & 15) } else { hi };
                let lo = nibble!(
                    LOW,
                    expected_low.add((first << 6 | expected_context) as usize),
                    before_low.add((hi << 4 | before >> 4) as usize),
                    above_low.add((al << 5 | above_context) as usize),
                    2 + usize::from(fits)
                );
                before = hi << 4 | lo;
                *p = before as u8;
                p = p.add(1);
                place = (place + 1).min(3);
                al = (al + 1) & 3;
                if unlikely(self.source.overrun()) {
                    return false;
                }
            }
        }
        self.p = p;
        true
    }
    #[inline(always)]
    unsafe fn pair(&mut self, state: usize, a: *mut Cdf16, b: *mut Cdf16) -> u32 {
        let whole = _mm256_set1_epi16(WEIGHT_SUM as i16);
        let mixed = _mm256_mulhi_epu16(_mm256_avg_epu16((*a).vec(), (*b).vec()), whole);
        let s = self.source.decode_in(state, _mm256_add_epi16(mixed, ramp()));
        self.move_token.learn(a, s);
        self.move_token.learn(b, s);
        s
    }
    #[inline(always)]
    unsafe fn single(&mut self, state: usize, a: *mut Cdf16) -> u32 {
        let whole = _mm256_set1_epi16(WEIGHT_SUM as i16);
        let s = self.source.decode_in(state, _mm256_add_epi16(_mm256_mulhi_epu16((*a).vec(), whole), ramp()));
        self.move_token.learn(a, s);
        s
    }
    #[inline(always)]
    unsafe fn exceed(&mut self, model: *mut Cdf16) -> Option<u32> {
        let mut g = self.single(TOKEN_A, model);
        if g == 15 {
            g += self.source.bits_in(TOKEN_B, 4);
        }
        if g > 24 {
            return None;
        }
        let mut v = 0;
        if g > 12 {
            v = self.source.bits_in(TOKEN_B, g - 12) << 12;
        }
        v |= self.source.bits_in(TOKEN_B, g.min(12));
        Some(v + (1 << g) - 1)
    }
}

/// `known` is what the block looks like without the bytes copied from before it. It is preceded by SLACK zeros and
/// followed by SLACK bytes that may be written.
unsafe fn decode_block(
    mut input: *const u8, end_of_input: *const u8, known: *mut u8, n: usize, before: u64, m: *mut LzModels,
    copies: &mut Vec<Sequence>, needs_resolve: &mut bool,
) -> bool {
    let t = &raw mut (*m).tok;
    macro_rules! model {
        ($table:ident, $i:expr) => {
            (&raw mut (*t).$table).cast::<Cdf16>().add($i as usize)
        };
    }
    let mut d = Decoder {
        lit: &raw mut (*m).lit,
        known,
        p: known,
        h: History::new(),
        weights: [DecoderWeights::new(equal_weights()); 4],
        literal_count: 0,
        literal_step: 0,
        move_token: Mover::new(0),
        move_expected: Mover::new(0),
        move_literal: Mover::new(0),
        source: RansReader::default(),
    };
    let end = known.add(n);
    let (mut sequence_count, mut token_step, mut pending) = (0u32, 0u32, 0u32);
    while d.p != end {
        let left = end_of_input.offset_from(input) as usize;
        if left < SEGMENT_HEAD {
            return false;
        }
        let size = (load::<u32>(input) & 0xff_ffff) as usize;
        let sequences = load::<u16>(input.add(3));
        let tail = u32::from(load::<u16>(input.add(5)));
        let stride = u32::from(*input.add(7));
        input = input.add(SEGMENT_HEAD);
        if stride.wrapping_sub(1) >= MAX_STRIDE || left - SEGMENT_HEAD < size || !d.source.init(input, input.add(size))
        {
            return false;
        }
        let stride = stride as usize;
        input = input.add(size);
        for _ in 0..sequences {
            if unlikely(sequence_count >= SCHEDULE[token_step as usize + 1]) {
                token_step += 1;
                d.move_token = Mover::new(token_rate(token_step));
            }
            sequence_count += 1;
            let mut pos = d.p.offset_from(known) as u32;
            let al = pos & 3;
            let (last_run, last_len, last_kind) = (d.h.last_run, d.h.last_len, d.h.last_kind);
            let head = d.pair(
                TOKEN_A,
                model!(head_length, d.h.last_step * 8 + last_run),
                model!(head_kind, last_kind * 4 + al),
            );
            let (mut run, mut kind) = (head >> 2, head & 3);
            if run == 3 {
                let s = d.pair(TOKEN_B, model!(run_length, last_len * 4 + kind), model!(run_run, last_run * 4 + al));
                run += s;
                if unlikely(s == 15) {
                    let Some(more) = d.exceed(model!(more, 0)) else {
                        return false;
                    };
                    run += more;
                }
            }
            if unlikely(run as usize > end.offset_from(d.p) as usize) {
                return false;
            }
            if run != 0 && !d.literals(run, stride) {
                return false;
            }
            pos = d.p.offset_from(known) as u32;
            let here = pos & 3;
            if kind == 3 {
                kind += d.single(TOKEN_B, model!(older, 0));
                if unlikely(kind > 4) {
                    return false;
                }
            }
            let repeats = kind.min(2);
            let mut len = d.pair(
                TOKEN_A,
                model!(len_length, (repeats * 8 + last_len) * 4 + here),
                model!(len_run, (repeats * 8 + size_class(run)) * 4 + here),
            );
            if unlikely(len == 15) {
                let Some(more) = d.exceed(model!(more, 1 + u32::from(kind > 0))) else {
                    return false;
                };
                len += more;
            }
            len += MIN_MATCH;
            let distance;
            if kind != 0 {
                distance = *d.h.rep.get_unchecked(kind as usize - 1);
            } else {
                let lc = length_class(len);
                let by_length = len.min(16) + u32::from(len > 32);
                let top = d.pair(TOKEN_B, model!(slot_class, lc), model!(slot_length, by_length));
                let fine = d.pair(TOKEN_A, model!(fine_slot, top), model!(fine_class, top * 8 + lc));
                let slot = top << 2 | fine >> 2;
                if slot < 4 {
                    distance = slot + 1;
                } else {
                    let bits = slot / 2 - 1;
                    let early = bits.min(2);
                    if unlikely(bits > 28) {
                        return false;
                    }
                    let left = bits - early;
                    let mut v = (2 | (slot & 1)) << early | (fine & 3) >> (2 - early);
                    if left >= 4 {
                        let mut mid = left - 4;
                        if unlikely(mid > 15) {
                            v = v << (mid - 15) | d.source.bits_in(TOKEN_B, mid - 15);
                            mid = 15;
                        }
                        if mid != 0 {
                            v = v << mid | d.source.bits_in(TOKEN_B, mid);
                        }
                        v = v << 4 | d.pair(TOKEN_B, model!(align_class, lc), model!(align_place, pos & 7));
                    } else if left != 0 {
                        let low = d.single(TOKEN_B, model!(rest, left * 4 + here));
                        v = v << left | (low & ((1 << left) - 1));
                    }
                    distance = v.wrapping_add(1);
                }
            }
            if unlikely(
                distance == 0
                    || distance > super::MAX_DISTANCE
                    || len as usize > end.offset_from(d.p) as usize
                    || u64::from(distance) > before + u64::from(pos)
                    || d.source.overrun(),
            ) {
                return false;
            }
            if likely(distance <= pos) {
                copy_match(d.p, distance as usize, len as usize, end);
            } else {
                // from before the block: unknown for now. A copy may run on into the block, but all of it counts.
                core::ptr::write_bytes(d.p, 0, len as usize);
                *needs_resolve = true;
            }
            copies.add(Sequence { literals: run + pending, length: len, distance });
            pending = 0;
            d.p = d.p.add(len as usize);
            d.h.add(kind, run, len, distance);
        }
        if tail != 0 {
            if tail as usize > end.offset_from(d.p) as usize || !d.literals(tail, stride) {
                return false;
            }
            pending += tail;
        }
        if !d.source.finished_cleanly() {
            return false;
        }
    }
    if pending != 0 {
        copies.add(Sequence { literals: pending, length: 0, distance: 0 });
    }
    input == end_of_input
}

/// Room for the block as the decoder of phase 1 sees it, behind SLACK zeros.
unsafe fn known_in(known: &mut Buffer<u8>, n: usize) -> *mut u8 {
    known.resize(n + 2 * SLACK);
    known[..SLACK].fill(0);
    known.mut_ptr().add(SLACK)
}

/// Encodes stream[begin, end). Everything before `begin` may be referenced. Returns the size, or 0 when the block does
/// not shrink enough to fit bound().
///
/// # Safety
/// The stream can be read SLACK bytes past `end`, and `out` has bound() bytes.
pub unsafe fn encode(
    stream: *const u8, begin: usize, end: usize, far: &[FarMatch], effort: Effort, out: *mut u8, ws: &mut Workspace,
) -> usize {
    let (block, n) = (stream.add(begin), end - begin);
    encode_with(block, n, effort, out, ws, |encoder, prices, room| {
        parse(block, n as u32, begin, far, effort, encoder, prices, room)
    })
}

/// Codes a block as the sequences say, however senseless they are: the last one has the length 0. For tests: spoiled bits
/// alone never get past the check at the end of a segment.
///
/// # Safety
/// As for `encode()`. The sequences cover n bytes.
#[cfg(feature = "testing")]
pub unsafe fn encode_sequences(
    block: *const u8, n: usize, list: &[Sequence], out: *mut u8, ws: &mut Workspace,
) -> usize {
    let (last, list) = list.split_last().unwrap();
    encode_with(block, n, Effort::Fast, out, ws, |encoder, _, _| {
        encoder.take(list);
        last.literals
    })
}

/// `parse` hands the sequences to the encoder and returns how many literals are left behind them.
#[inline(always)]
unsafe fn encode_with(
    block: *const u8, n: usize, effort: Effort, out: *mut u8, ws: &mut Workspace,
    parse: impl FnOnce(&mut BlockEncoder, *mut u8, &mut Parsing) -> u32,
) -> usize {
    if n == 0 {
        return 0;
    }
    // two symbols for every literal, and for a sequence, which may cover just two bytes, whatever it can take
    let events = SEGMENT_EVENTS.min(n * SEQUENCE_EVENTS / MIN_MATCH as usize) + SEQUENCE_EVENTS;
    let listed = (events / 2).min(n) + 8; // literals are listed in groups of eight
    ws.coded.resize(events);
    ws.stream.resize(2 * events + 4 * STATES + 2);
    ws.lit_at.resize(listed);
    ws.lit_event.resize(listed);
    ws.lit_expected.resize(listed);
    let mut prices = core::ptr::null_mut();
    if effort >= Effort::Normal {
        ws.literal_prices.resize(65536);
        prices = ws.literal_prices.mut_ptr();
    }
    let mut encoder = BlockEncoder {
        data: block,
        n,
        known: known_in(&mut ws.known, n),
        m: models_in(&mut ws.models),
        weights: [EncoderWeights::new(equal_weights()); 4],
        events: ws.coded.mut_ptr(),
        next: ws.coded.mut_ptr(),
        stream_end: ws.stream.mut_ptr().add(ws.stream.len()),
        lit_at: ws.lit_at.mut_ptr(),
        lit_event: ws.lit_event.mut_ptr(),
        lit_expected: ws.lit_expected.mut_ptr(),
        mover: Mover::new(0),
        out,
        out_end: out.add(bound(n)),
        prices,
        literals: 0,
        sequences: 0,
        pos: 0,
        seen: 0,
        holes: false,
        hist: History::new(),
        literal_count: 0,
        literal_step: 0,
        sequence_count: 0,
        token_step: 0,
    };
    let rest = parse(&mut encoder, prices, &mut ws.parsing);
    let stop = encoder.finish(rest as usize);
    if stop.is_null() { 0 } else { stop.offset_from(out) as usize }
}

/// Phase 1: restores block[0, n) apart from bytes copied from before the block and lists all copies in `copies`.
/// `before` is how much of the stream precedes the block. Writes nothing past the block. `needs_resolve` tells whether
/// phase 2 has anything to do.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `block` has n bytes.
pub unsafe fn decode(
    input: *const u8, size: usize, block: *mut u8, n: usize, before: u64, copies: &mut Vec<Sequence>,
    needs_resolve: &mut bool, ws: &mut Workspace,
) -> bool {
    copies.clear();
    *needs_resolve = false;
    if n == 0 {
        return size == 0;
    }
    // The block is decoded aside so that neighbouring blocks can be decoded at the same time.
    let known = known_in(&mut ws.known, n);
    let models = models_in(&mut ws.models);
    if !decode_block(input, input.add(size), known, n, before, models, copies, needs_resolve) {
        return false;
    }
    core::ptr::copy_nonoverlapping(known, block, n);
    true
}

/// Phase 2: completes the block in place.
///
/// # Safety
/// block - distance is complete for every copy, and there.
pub unsafe fn resolve(block: *mut u8, n: usize, copies: &[Sequence]) {
    let mut at = 0;
    for s in copies {
        at += s.literals as usize;
        if s.length == 0 || at + s.length as usize > n {
            break;
        }
        copy_exact(block.add(at), s.distance as usize, s.length as usize);
        at += s.length as usize;
    }
}
