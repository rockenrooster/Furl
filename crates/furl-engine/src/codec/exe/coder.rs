//! Adaptive coding of 4-bit symbols: rANS driven by 16-way cumulative tables that are searched, mixed and updated with
//! single AVX2 instructions.
//!
//! All field models are written once, over a `Port`: `SymbolSink` records symbols (the encoder), `SymbolSource` decodes
//! them. Both adapt the tables in exactly the same way. Models work on a copy of the port, its `Cursor`, so that its
//! state can stay in registers.
use core::arch::x86_64::*;
use core::mem::MaybeUninit;
use core::num::NonZeroU32;

use super::bits::mask;
use crate::base::{Buffer, load, store};

const PROB_BITS: u32 = 15;
pub const PROB_ONE: u32 = 1 << PROB_BITS;
/// The state lives in [2^16, 2^32) and is refilled 16 bits at a time.
const STATE_MIN: u32 = 1 << 16;

/// Cumulative distribution over 16 symbols: lane i < 15 holds P(symbol <= i) in 1/32768. The last one would always be
/// 32768. Its top bit is set, which makes it negative as a signed number; the search relies on that. The other bits are
/// a gauge: they grow with every symbol seen and control the learning rate.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Nibble(pub [u16; 16]);

#[repr(C, align(64))]
struct Targets([Nibble; 16]);
/// Every symbol keeps at least `FLOOR` / 32768, so all frequencies stay positive (rounding in the update never closes a
/// gap completely).
const FLOOR: u32 = 2;
/// Where a table moves when symbol s was seen. The gauge moves towards 65535.
static TARGET: Targets = {
    let mut t = [Nibble([0; 16]); 16];
    let mut s = 0;
    while s < 16 {
        let mut i = 0;
        while i < 15 {
            t[s].0[i] = if i < s { (i as u32 + 1) * FLOOR } else { PROB_ONE - (15 - i as u32) * FLOOR } as u16;
            i += 1;
        }
        t[s].0[15] = 0xffff;
        s += 1;
    }
    Targets(t)
};
/// About this many symbols are averaged before old ones start to fade.
const LIMIT: u32 = 60;
#[repr(C, align(64))]
struct Rates([u16; 64]);
/// Learning rate by gauge. A table starts as a plain average of the n symbols seen so far, with rate 1 / (n + 1.5),
/// which leaves the gauge (n + 0.5) / 0.5 times closer to its end; later the rate is constant.
static RATE: Rates = {
    let mut r = [0; 64];
    let mut i = 0;
    while i < 64 {
        let left = 2 * (64 - i as u32) - 1; // in 1/128 of the way, middle of the step
        let rate = PROB_ONE * left / (64 + left);
        r[i] = if i == 63 || rate < PROB_ONE / LIMIT { PROB_ONE / LIMIT } else { rate } as u16;
        i += 1;
    }
    Rates(r)
};
static KEEP: Nibble = {
    let mut v = [0xffff; 16];
    v[15] = 0x8000;
    Nibble(v)
};

impl Nibble {
    #[inline(always)]
    fn get(&self) -> __m256i {
        unsafe { _mm256_load_si256(self.0.as_ptr().cast()) }
    }
    #[inline(always)]
    fn learn(&mut self, symbol: u32) {
        debug_assert!(symbol < 16);
        let rate = RATE.0[(self.0[15] >> 9 & 63) as usize];
        unsafe {
            let now = self.get();
            let target = TARGET.0.get_unchecked(symbol as usize).get();
            let step = _mm256_mulhrs_epi16(_mm256_sub_epi16(target, now), _mm256_set1_epi16(rate as i16));
            _mm256_store_si256(self.0.as_mut_ptr().cast(), _mm256_add_epi16(now, step));
        }
    }
}

/// A x B adaptive tables, numbered `a * B + b`. Nothing but `Nibble`s.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct NibbleSet<const A: usize, const B: usize = 1>([[Nibble; B]; A]);
pub trait Set {
    fn get(&self, i: u32) -> __m256i;
    fn learn(&mut self, i: u32, symbol: u32);
}
impl<const A: usize, const B: usize> Set for NibbleSet<A, B> {
    #[inline(always)]
    fn get(&self, i: u32) -> __m256i {
        debug_assert!((i as usize) < A * B);
        unsafe { &*self.0.as_ptr().cast::<Nibble>().add(i as usize) }.get()
    }
    #[inline(always)]
    fn learn(&mut self, i: u32, symbol: u32) {
        debug_assert!((i as usize) < A * B);
        unsafe { &mut *self.0.as_mut_ptr().cast::<Nibble>().add(i as usize) }.learn(symbol);
    }
}

#[inline(always)]
pub fn average(a: __m256i, b: __m256i) -> __m256i {
    unsafe { _mm256_avg_epu16(a, b) }
}

/// One side of the coder.
pub trait Port {
    type Cursor: Cursor;
    /// `symbols`: how many will be coded at most.
    fn open(&mut self, symbols: usize) -> Self::Cursor;
    fn close(&mut self, c: Self::Cursor);
}
pub trait Cursor {
    const DECODE: bool;
    /// Codes a symbol and returns it. The decoder does not look at `symbol`.
    fn code(&mut self, cdf: __m256i, symbol: u32) -> u32;
    /// The same for 1 to 15 bits that are not worth modelling.
    fn raw(&mut self, value: u32, n: u32) -> u32;
}

/// Lower and upper bound of a symbol.
#[inline(always)]
fn bounds(cdf: __m256i, symbol: u32) -> (u32, u32) {
    #[repr(C, align(32))]
    struct Bounds([u16; 32]);
    let mut b = MaybeUninit::<Bounds>::uninit();
    unsafe {
        let p = b.as_mut_ptr().cast::<u16>();
        *p.add(15) = 0;
        _mm256_store_si256(p.add(16).cast(), _mm256_and_si256(cdf, KEEP.get()));
        (*p.add(15 + symbol as usize) as u32, *p.add(16 + symbol as usize) as u32)
    }
}

/// Encoder side: keeps the interval of every symbol. rANS runs backwards, so the bytes are made at the end.
pub struct SymbolSink {
    intervals: Buffer<u32>, // lower bound | frequency << 16
    size: usize,
}
/// Writes directly to the memory for which `open()` has made room.
pub struct SinkCursor {
    next: *mut u32,
}
impl SymbolSink {
    const FIRST_CAPACITY: usize = 1 << 17; // enough for 1 MB of code

    pub const fn new() -> Self {
        Self { intervals: Buffer::new(), size: 0 }
    }
    pub fn clear(&mut self) {
        self.size = 0;
    }
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
    /// The coded stream: the initial state (4 bytes), then 16-bit words. It is written downwards from `end`, as the
    /// symbols are coded last to first; returns where it begins. Takes at most `max_size()` bytes.
    pub unsafe fn finish(&self, end: *mut u8) -> *mut u8 {
        let mut at = end;
        let mut x = STATE_MIN;
        for i in (0..self.size).rev() {
            let interval = *self.intervals.ptr().add(i);
            let low = interval & 0xffff;
            let frequency = NonZeroU32::new_unchecked(interval >> 16);
            if x as u64 >= (frequency.get() as u64) << 17 {
                // a symbol never needs more than one word
                at = at.sub(2);
                store(at, x as u16);
                x >>= 16;
            }
            x = ((x / frequency) << PROB_BITS) + x % frequency + low;
        }
        at = at.sub(4);
        store(at, x);
        at
    }
    pub fn max_size(&self) -> usize {
        4 + 2 * self.size
    }
}
impl Port for SymbolSink {
    type Cursor = SinkCursor;
    #[inline(always)]
    fn open(&mut self, symbols: usize) -> SinkCursor {
        let needed = self.size.checked_add(symbols).unwrap_or_else(|| crate::base::memory::no_memory());
        if self.intervals.capacity() < needed {
            self.intervals.resize(self.size); // it does not know how much of it is in use
            self.intervals.grow(needed.max(Self::FIRST_CAPACITY));
        }
        SinkCursor { next: unsafe { self.intervals.mut_ptr().add(self.size) } }
    }
    #[inline(always)]
    fn close(&mut self, c: SinkCursor) {
        self.size = unsafe { c.next.offset_from(self.intervals.ptr()) } as usize;
    }
}
impl Cursor for SinkCursor {
    const DECODE: bool = false;
    #[inline(always)]
    fn code(&mut self, cdf: __m256i, symbol: u32) -> u32 {
        debug_assert!(symbol < 16);
        let (low, high) = bounds(cdf, symbol);
        debug_assert!(low < high && high <= PROB_ONE, "{symbol}: {low} {high}");
        unsafe {
            *self.next = low | high.wrapping_sub(low) << 16;
            self.next = self.next.add(1);
        }
        symbol
    }
    #[inline(always)]
    fn raw(&mut self, value: u32, n: u32) -> u32 {
        unsafe {
            *self.next = value << (PROB_BITS - n) | 1 << (PROB_BITS - n + 16);
            self.next = self.next.add(1);
        }
        value
    }
}

/// Decoder side. Reads past the end of the stream repeat its end and are noticed by `finished()`.
#[derive(Clone, Copy)]
pub struct SymbolSource {
    next: *const u8,
    end: *const u8,
    state: u32,
}
impl SymbolSource {
    pub const fn new() -> Self {
        Self { next: core::ptr::null(), end: core::ptr::null(), state: 0 }
    }
    /// `data` needs two readable bytes after its end, and to stay where it is as long as symbols are read.
    #[must_use]
    pub unsafe fn start(&mut self, data: *const u8, size: usize) -> bool {
        if size < 4 || size % 2 != 0 {
            return false;
        }
        *self = Self { next: data.add(4), end: data.add(size), state: load(data) };
        self.state >= STATE_MIN
    }
    /// True when exactly the whole stream was used. A cheap integrity check, not a checksum.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.next == self.end && self.state == STATE_MIN
    }
    /// Refilling is needed at random, so it is done with arithmetic that no compiler turns into a branch.
    #[inline(always)]
    fn advance(&mut self, frequency: u32, offset: u32) {
        let x = frequency.wrapping_mul(self.state >> PROB_BITS).wrapping_add(offset);
        let refill = mask(x < STATE_MIN);
        unsafe {
            self.state = x << (refill & 16) | (load::<u16>(self.next) as u32 & refill);
            let next = self.next.add((refill & 2) as usize);
            self.next = if next > self.end { self.end } else { next };
        }
    }
}
impl Port for SymbolSource {
    type Cursor = SymbolSource;
    #[inline(always)]
    fn open(&mut self, _: usize) -> SymbolSource {
        *self
    }
    #[inline(always)]
    fn close(&mut self, c: SymbolSource) {
        *self = c;
    }
}
impl Cursor for SymbolSource {
    const DECODE: bool = true;
    #[inline(always)]
    fn code(&mut self, cdf: __m256i, _: u32) -> u32 {
        let slot = self.state & (PROB_ONE - 1);
        let above = unsafe { _mm256_cmpgt_epi16(cdf, _mm256_set1_epi16(slot as i16)) };
        // Lane 15 is negative and never "above"; bit 30 stands in for it.
        let found = unsafe { _mm256_movemask_epi8(above) } as u32 | 1 << 30;
        let symbol = found.trailing_zeros() >> 1;
        let (low, high) = bounds(cdf, symbol);
        self.advance(high.wrapping_sub(low), slot.wrapping_sub(low));
        symbol
    }
    #[inline(always)]
    fn raw(&mut self, _: u32, n: u32) -> u32 {
        let slot = self.state & (PROB_ONE - 1);
        let rest = PROB_BITS - n;
        self.advance(1 << rest, slot & ((1 << rest) - 1));
        slot >> rest
    }
}

/// Codes one symbol with the average of two tables.
#[inline(always)]
pub fn code_mixed(io: &mut impl Cursor, a: &mut impl Set, i: u32, b: &mut impl Set, j: u32, symbol: u32) -> u32 {
    let symbol = io.code(average(a.get(i), b.get(j)), symbol);
    a.learn(i, symbol);
    b.learn(j, symbol);
    symbol
}
/// Codes one symbol with one table.
#[inline(always)]
pub fn code_single(io: &mut impl Cursor, a: &mut impl Set, i: u32, symbol: u32) -> u32 {
    let symbol = io.code(a.get(i), symbol);
    a.learn(i, symbol);
    symbol
}
