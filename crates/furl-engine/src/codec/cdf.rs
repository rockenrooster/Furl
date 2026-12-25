//! Adaptive 16-symbol models and the rANS coder that codes with them.
//!
//! A model is sixteen 16-bit cumulative probabilities, one AVX2 register. Decoding compares all of them at once,
//! updating moves all of them at once, and several models are mixed by adding weighted registers, so a prediction
//! from many contexts costs a handful of instructions per 4-bit symbol.
use core::arch::x86_64::*;

use crate::base::{Plain, SLACK, likely, load, store, unlikely};

pub const PROB_BITS: u32 = 15;
pub const PROB_ONE: u32 = 1 << PROB_BITS;

/// c[i] = P(symbol < i) * 32768 for i = 1..15. Lane 0 would always be 0; it is used as a gauge of how much the model
/// has seen instead (it drifts from 0 towards 32767 with every update) and is masked out when mixing.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Cdf16 {
    pub c: [u16; 16],
}
unsafe impl Plain for Cdf16 {}
impl Cdf16 {
    pub const NEW: Self = {
        let mut c = [0; 16];
        let mut i = 0;
        while i < 16 {
            c[i] = i as u16 * 2048;
            i += 1;
        }
        Self { c }
    };
    #[inline(always)]
    pub fn vec(&self) -> __m256i {
        unsafe { _mm256_load_si256(self.c.as_ptr().cast()) }
    }
    #[inline(always)]
    pub fn set(&mut self, v: __m256i) {
        unsafe { _mm256_store_si256(self.c.as_mut_ptr().cast(), v) }
    }
}

/// Models for one byte coded as two nibbles.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct CdfByte {
    pub high: Cdf16,
    pub low: [Cdf16; 16],
}
unsafe impl Plain for CdfByte {}

/// Types that consist of nothing but `Cdf16`.
pub unsafe trait Models: Sized {
    /// Starts all of them anew.
    fn reset(&mut self) {
        let n = size_of::<Self>() / size_of::<Cdf16>();
        unsafe { core::slice::from_raw_parts_mut(core::ptr::from_mut(self).cast::<Cdf16>(), n) }.fill(Cdf16::NEW);
    }
    const COUNT: usize = {
        assert!(size_of::<Self>() % size_of::<Cdf16>() == 0);
        size_of::<Self>() / size_of::<Cdf16>()
    };
}

/// Smallest probability any symbol can get after mixing, in 1/32768.
pub const FLOOR: u32 = 16;
/// Weights of a mix must sum to this, which leaves exactly the room the floor needs.
pub const WEIGHT_SUM: u32 = 65536 - 2 * 16 * FLOOR;

#[repr(C, align(32))]
struct StepTable([[u16; 16]; 16]);
/// Where a model drifts to after seeing symbol s.
static STEP: StepTable = {
    let mut t = [[0; 16]; 16];
    let mut s = 0;
    while s < 16 {
        let mut i = 0;
        while i < 16 {
            t[s][i] = if i > s || i == 0 { 32767 } else { 0 };
            i += 1;
        }
        s += 1;
    }
    StepTable(t)
};
#[repr(C, align(32))]
struct RampTable {
    add: [u16; 16],
    mask: [u16; 16],
}
static RAMP: RampTable = {
    let (mut add, mut mask) = ([0; 16], [0xffff; 16]);
    let mut i = 0;
    while i < 16 {
        add[i] = (i as u32 * FLOOR) as u16;
        i += 1;
    }
    mask[0] = 0;
    RampTable { add, mask }
};
/// Adaptation shift by gauge / 1024: quick first steps, then the model's own steady rate.
const fn rate_table(steady: u8) -> [u8; 32] {
    let mut t = [0; 32];
    let mut i = 0;
    while i < 32 {
        let r = match i {
            0..8 => 1,
            8..22 => 2,
            22..26 => 3,
            26..29 => 4,
            29 => 5,
            _ => 7,
        };
        t[i] = if r < steady { r } else { steady };
        i += 1;
    }
    t
}
struct Rate<const STEADY: u8>;
impl<const STEADY: u8> Rate<STEADY> {
    const TABLE: &'static [u8; 32] = &rate_table(STEADY);
}

/// What the floor adds to every lane.
#[inline(always)]
pub fn ramp() -> __m256i {
    unsafe { _mm256_load_si256(RAMP.add.as_ptr().cast()) }
}
#[inline(always)]
pub fn step(s: u32) -> __m256i {
    unsafe { _mm256_load_si256(STEP.0.as_ptr().add(s as usize).cast()) }
}
/// Adds the probability floor and clears lane 0.
#[inline(always)]
pub fn with_floor(v: __m256i) -> __m256i {
    unsafe {
        let v = _mm256_add_epi16(v, _mm256_load_si256(RAMP.add.as_ptr().cast()));
        _mm256_and_si256(v, _mm256_load_si256(RAMP.mask.as_ptr().cast()))
    }
}
/// Constant adaptation rate.
#[inline(always)]
pub fn adapt<const RATE: i32>(m: &mut Cdf16, s: u32) {
    unsafe {
        let v = m.vec();
        m.set(_mm256_add_epi16(v, _mm256_srai_epi16::<RATE>(_mm256_sub_epi16(step(s), v))));
    }
}
/// Fast start, then `STEADY`.
#[inline(always)]
pub fn adapt_warm<const STEADY: u8>(m: &mut Cdf16, s: u32) {
    unsafe {
        let v = m.vec();
        let r = _mm_cvtsi32_si128(i32::from(Rate::<STEADY>::TABLE[usize::from(m.c[0] >> 10) & 31]));
        m.set(_mm256_add_epi16(v, _mm256_sra_epi16(_mm256_sub_epi16(step(s), v), r)));
    }
}

// ---- mixing

/// Weights of up to four models, learned from which of them predicts best.
///
/// The update is one step of expectation maximisation for a mixture: every weight moves towards the share its model
/// had in the probability of the symbol that came. Weights therefore stay positive and keep their sum without any
/// clamping. Single precision IEEE operations are exactly specified, so encoder and decoder agree on any machine.
#[derive(Clone, Copy)]
pub struct Weights<const N: usize> {
    w: [__m256i; N], // ready to multiply with
    f: __m128,
}
impl<const N: usize> Default for Weights<N> {
    fn default() -> Self {
        Self::new()
    }
}
impl<const N: usize> Weights<N> {
    pub fn new() -> Self {
        const { assert!(N >= 2 && N <= 4) };
        unsafe {
            let mut x = Self { w: [_mm256_setzero_si256(); N], f: _mm_setzero_ps() };
            x.assign(_mm_set1_ps(1.0 / N as f32));
            x
        }
    }

    /// w' = (1 - 1/2^RATE) w + 1/2^RATE * posterior, with a small uniform share that keeps every model alive.
    ///
    /// # Safety
    /// All of m can be read.
    #[inline(always)]
    pub unsafe fn learn<const RATE: u32>(&mut self, m: [*const Cdf16; N], s: u32) {
        let rate: f32 = 1.0 / (1u32 << RATE) as f32;
        const SHARE: f32 = 0.02;
        // c[s] and c[s + 1] of every model in one 32-bit lane each; the borders are 0 and 32768 by definition
        let at = |i: usize| load::<i32>(m[i].cast::<u8>().add(2 * s as usize));
        let mut x = _mm_cvtsi32_si128(at(0));
        x = _mm_insert_epi32::<1>(x, at(1));
        if N > 2 {
            x = _mm_insert_epi32::<2>(x, at(2));
        }
        if N > 3 {
            x = _mm_insert_epi32::<3>(x, at(3));
        }
        let keep: u32 = match s {
            0 => 0xffff_0000,
            15 => 0x0000_ffff,
            _ => 0xffff_ffff,
        };
        x = _mm_and_si128(x, _mm_set1_epi32(keep as i32));
        x = _mm_or_si128(x, _mm_set1_epi32(if s == 15 { 0x8000_0000u32 as i32 } else { 0 }));
        let p = _mm_cvtepi32_ps(_mm_sub_epi32(_mm_srli_epi32::<16>(x), _mm_and_si128(x, _mm_set1_epi32(0xffff))));
        let share = _mm_mul_ps(self.f, p);
        let mut sum = _mm_add_ps(share, _mm_movehl_ps(share, share));
        sum = _mm_add_ss(_mm_add_ss(sum, _mm_shuffle_ps::<1>(sum, sum)), _mm_set_ss(0.01));
        let gain = _mm_div_ss(_mm_set_ss(rate * (1.0 - SHARE)), sum);
        let w = _mm_add_ps(
            _mm_add_ps(_mm_mul_ps(self.f, _mm_set1_ps(1.0 - rate)), _mm_mul_ps(share, _mm_shuffle_ps::<0>(gain, gain))),
            _mm_set1_ps(rate * SHARE / N as f32),
        );
        self.assign(w);
    }

    #[inline(always)]
    unsafe fn assign(&mut self, w: __m128) {
        self.f = w;
        // truncation keeps the sum at or below WEIGHT_SUM
        let q = _mm_cvttps_epi32(_mm_mul_ps(w, _mm_set1_ps((WEIGHT_SUM - 8) as f32)));
        let narrow = _mm_packus_epi32(q, q);
        self.w[0] = _mm256_broadcastw_epi16(narrow);
        self.w[1] = _mm256_broadcastw_epi16(_mm_srli_si128::<2>(narrow));
        if N > 2 {
            self.w[2] = _mm256_broadcastw_epi16(_mm_srli_si128::<4>(narrow));
        }
        if N > 3 {
            self.w[3] = _mm256_broadcastw_epi16(_mm_srli_si128::<6>(narrow));
        }
    }
}

/// # Safety
/// All of m can be read.
#[inline(always)]
pub unsafe fn mix<const N: usize>(m: [*const Cdf16; N], w: &Weights<N>) -> __m256i {
    let mut sum = _mm256_mulhi_epu16((*m[0]).vec(), w.w[0]);
    let mut i = 1;
    while i < N {
        sum = _mm256_add_epi16(sum, _mm256_mulhi_epu16((*m[i]).vec(), w.w[i]));
        i += 1;
    }
    with_floor(sum)
}
#[inline(always)]
pub fn alone(m: &Cdf16) -> __m256i {
    unsafe { with_floor(_mm256_mulhi_epu16(m.vec(), _mm256_set1_epi16(WEIGHT_SUM as i16))) }
}

// ---- rANS: 32-bit states, 16-bit renormalisation, 15-bit probabilities
//
// Several states share one stream. Which state codes which symbol is fixed by the format of the stream, so the
// processor can work on several symbols at once.

pub const RANS_LOW: u32 = 1 << 16;

/// The probabilities of a prediction in memory, with the last one behind them.
#[repr(C, align(32))]
struct Spread([u16; 32]);
impl Spread {
    #[inline(always)]
    fn of(dist: __m256i) -> Self {
        let mut x = core::mem::MaybeUninit::<Self>::uninit();
        unsafe {
            let c = x.as_mut_ptr().cast::<u16>();
            _mm256_store_si256(c.cast(), dist);
            *c.add(16) = PROB_ONE as u16;
            x.assume_init()
        }
    }
    /// Start and frequency of a symbol.
    #[inline(always)]
    fn at(&self, s: u32) -> (u32, u32) {
        unsafe {
            let c = self.0.as_ptr().add(s as usize);
            let start = u32::from(*c);
            (start, u32::from(*c.add(1)) - start)
        }
    }
}

#[derive(Clone, Copy)]
pub struct RansReader<const STATES: usize> {
    x: [u32; STATES],
    p: *const u8,
    end: *const u8,
}
impl<const STATES: usize> Default for RansReader<STATES> {
    fn default() -> Self {
        Self { x: [0; STATES], p: core::ptr::null(), end: core::ptr::null() }
    }
}
impl<const STATES: usize> RansReader<STATES> {
    /// # Safety
    /// The input must be readable SLACK bytes past `end`, as long as this is used.
    pub unsafe fn init(&mut self, p: *const u8, end: *const u8) -> bool {
        const { assert!(4 * STATES <= SLACK) };
        if (end as usize) - (p as usize) < 4 * STATES {
            return false;
        }
        for i in 0..STATES {
            self.x[i] = load(p.add(4 * i));
        }
        self.p = p.add(4 * STATES);
        self.end = end;
        true
    }
    #[inline(always)]
    pub unsafe fn decode<const STATE: usize>(&mut self, dist: __m256i) -> u32 {
        self.decode_in(STATE, dist)
    }
    /// The same for a state that is worked out, but known to the compiler.
    #[inline(always)]
    pub unsafe fn decode_in(&mut self, state: usize, dist: __m256i) -> u32 {
        let x = self.x[state];
        let v = x & (PROB_ONE - 1);
        let gt = _mm256_cmpgt_epi16(dist, _mm256_set1_epi16(v as i16));
        // no lane above: 32/2 - 1
        let s = (_tzcnt_u32(_mm256_movemask_epi8(gt) as u32) >> 1).wrapping_sub(1);
        let (start, freq) = Spread::of(dist).at(s);
        self.refill(state, freq.wrapping_mul(x >> PROB_BITS).wrapping_add(v).wrapping_sub(start));
        s
    }
    /// n raw bits, n <= 15
    #[inline(always)]
    pub unsafe fn bits<const STATE: usize>(&mut self, n: u32) -> u32 {
        self.bits_in(STATE, n)
    }
    #[inline(always)]
    pub unsafe fn bits_in(&mut self, state: usize, n: u32) -> u32 {
        let x = self.x[state];
        self.refill(state, x >> n);
        x & ((1 << n) - 1)
    }
    /// One of two symbols. `p`: probability of 0 in 1/32768, not too close to either end.
    #[inline(always)]
    pub unsafe fn flag_in(&mut self, state: usize, p: u32) -> u32 {
        let x = self.x[state];
        let v = x & (PROB_ONE - 1);
        let s = v >= p;
        let (start, freq) = if s { (p, PROB_ONE - p) } else { (0, p) };
        self.refill(state, freq.wrapping_mul(x >> PROB_BITS).wrapping_add(v).wrapping_sub(start));
        s.into()
    }
    /// The next state becomes the first one, for those that let them take turns.
    #[inline(always)]
    pub fn turn(&mut self) {
        let first = self.x[0];
        let mut i = 1;
        while i < STATES {
            self.x[i - 1] = self.x[i];
            i += 1;
        }
        self.x[STATES - 1] = first;
    }
    #[inline(always)]
    unsafe fn refill(&mut self, state: usize, x: u32) {
        let more = x << 16 | u32::from(load::<u16>(self.p));
        let need = x < RANS_LOW;
        self.x[state] = if need { more } else { x };
        self.p = self.p.add(2 * usize::from(need));
    }
    /// True once more input was used than there is. Check at least every 16 symbols: the reads stay inside the slack.
    #[inline(always)]
    pub fn overrun(&self) -> bool {
        self.p > self.end
    }
    /// For those that cannot check so often: to be called after every symbol. It never gets farther than this, and stays `overrun()`.
    #[inline(always)]
    pub fn stay_near(&mut self) {
        if unlikely(self.p > self.end) {
            self.p = self.end.wrapping_add(1);
        }
    }
    pub fn finished_cleanly(&self) -> bool {
        self.p == self.end && self.x.iter().all(|x| *x == RANS_LOW)
    }
}

/// Coded symbols are collected first because rANS writes back to front.
///
/// start | freq << 15 | state << 30; for raw bits: value | (RAW + count) << 15 | state << 30
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Coded(u32);
unsafe impl Plain for Coded {}
/// Real frequencies stay below: the floor keeps 15 * FLOOR for the others.
const RAW: u32 = 0x7ff0;
impl Coded {
    #[inline(always)]
    pub fn new(start: u32, freq: u32, state: usize) -> Self {
        Self(start | freq << 15 | (state as u32) << 30)
    }
    #[inline(always)]
    pub fn raw(v: u32, n: u32, state: usize) -> Self {
        Self(v | (RAW + n) << 15 | (state as u32) << 30)
    }
}

#[derive(Clone, Copy)]
pub struct Collector<const STATES: usize> {
    begin: *mut Coded,
    p: *mut Coded,
}
impl<const STATES: usize> Default for Collector<STATES> {
    fn default() -> Self {
        Self { begin: core::ptr::null_mut(), p: core::ptr::null_mut() }
    }
}
impl<const STATES: usize> Collector<STATES> {
    /// # Safety
    /// There is room for all that is put until the next `flush`.
    pub unsafe fn start(&mut self, p: *mut Coded) {
        const { assert!(STATES <= 4) };
        self.begin = p;
        self.p = p;
    }
    #[inline(always)]
    pub unsafe fn put<const STATE: usize>(&mut self, dist: __m256i, s: u32) {
        self.put_in(STATE, dist, s);
    }
    #[inline(always)]
    pub unsafe fn put_in(&mut self, state: usize, dist: __m256i, s: u32) {
        let (start, freq) = Spread::of(dist).at(s);
        self.p.write(Coded::new(start, freq, state));
        self.p = self.p.add(1);
    }
    #[inline(always)]
    pub unsafe fn bits<const STATE: usize>(&mut self, v: u32, n: u32) {
        self.bits_in(STATE, v, n);
    }
    #[inline(always)]
    pub unsafe fn bits_in(&mut self, state: usize, v: u32, n: u32) {
        self.p.write(Coded::raw(v, n, state));
        self.p = self.p.add(1);
    }
    #[inline(always)]
    pub unsafe fn flag_in(&mut self, state: usize, p: u32, s: u32) {
        let (start, freq) = if s != 0 { (p, PROB_ONE - p) } else { (0, p) };
        self.p.write(Coded::new(start, freq, state));
        self.p = self.p.add(1);
    }
    pub fn len(&self) -> usize {
        unsafe { self.p.offset_from(self.begin) as usize }
    }
    pub fn is_empty(&self) -> bool {
        self.p == self.begin
    }
    pub const fn worst_bytes(symbols: usize) -> usize {
        2 * symbols + 4 * STATES + 2
    }

    /// Writes the stream so that it ends at `end`; returns its first byte. Starts over afterwards.
    pub unsafe fn flush(&mut self, end: *mut u8) -> *mut u8 {
        let first = Self::write(self.begin, self.p, end);
        self.p = self.begin;
        first
    }
    /// The same for the symbols [begin, stop).
    pub unsafe fn write(begin: *const Coded, stop: *const Coded, mut end: *mut u8) -> *mut u8 {
        let mut x = [RANS_LOW; 4];
        let mut q = stop;
        while q != begin {
            q = q.sub(1);
            let v = (*q).0;
            let (f, start) = (v >> 15 & 0x7fff, v & 0x7fff);
            let state = x.get_unchecked_mut((v >> 30) as usize);
            let mut y = *state;
            if likely(f < RAW) {
                let spill = u64::from(y) >= u64::from(f) << 17;
                store(end.sub(2), y as u16);
                end = end.sub(2 * usize::from(spill));
                y = if spill { y >> 16 } else { y };
                *state = y
                    .wrapping_add(start)
                    .wrapping_add((y.checked_div(f).unwrap_unchecked()).wrapping_mul(PROB_ONE - f));
            } else {
                let n = f - RAW;
                if n != 0 && y >= 1 << (32 - n) {
                    end = end.sub(2);
                    store(end, y as u16);
                    y >>= 16;
                }
                *state = y << n | start;
            }
        }
        end = end.sub(4 * STATES);
        for i in 0..STATES {
            store(end.add(4 * i), x[i]);
        }
        end
    }
}
