//! Codec for rows of numbers that change smoothly: sound, uncompressed pictures, measurements.
//!
//! Every sample is predicted from its neighbours by a small linear filter that tunes itself while it runs. What
//! remains, the prediction error, is coded with models chosen by how large the errors nearby were. This is far denser
//! than looking for repeated bytes, which noise destroys, and quicker than sorting.
mod guess;

use core::arch::x86_64::*;

pub use guess::guess;

use super::cdf::*;
use crate::base::{Buffer, load, log2_floor, store, unlikely};

pub const MAX_BLOCK: usize = 1 << 26;
pub const MAX_CHANNELS: usize = 8;
pub const MIN_ROW: u32 = 32;
pub const MAX_ROW: u32 = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    /// Bytes per sample, 1 or 2.
    pub width: u8,
    /// Most significant byte first.
    pub big: bool,
    /// Two's complement.
    pub negative: bool,
    /// Samples of all channels take turns.
    pub channels: u8,
    /// Pictures: samples per channel in a row. 0 for sound and other series.
    pub row: u32,
    /// Bytes before the first sample.
    pub skip: u32,
}
impl Default for Shape {
    fn default() -> Self {
        Self { width: 2, big: false, negative: false, channels: 1, row: 0, skip: 0 }
    }
}
impl Shape {
    pub fn valid(&self) -> bool {
        matches!(self.width, 1 | 2)
            && (1..=MAX_CHANNELS as u8).contains(&self.channels)
            && (self.row == 0 || (MIN_ROW..=MAX_ROW).contains(&self.row))
            && self.skip < 64
    }
}

#[derive(Default)]
pub struct Workspace {
    values: Buffer<f32>, // recent samples, channel by channel
    errors: Buffer<u16>, // sizes of their prediction errors
    coded: Buffer<Coded>,
    stream: Buffer<u8>,
    models: Buffer<Cdf16>,
}

/// Worst case size of `encode()` output for n input bytes.
pub const fn bound(n: usize) -> usize {
    n + n / 2 + 4096
}

// Two stretches of the block are coded in turns, one sample each, which gives the processor two independent chains of
// work. Each has a rANS state for what is modelled and one for the noise below it. The models are shared.
const LANES: usize = 2;
const STATES: usize = 4;
const SOUND_CHUNK: u32 = 4096; // sound is coded channel after channel in chunks of this many samples
const SEGMENT: usize = 32 * 1024; // samples between two starts of the coder
const REACH: usize = 16; // how far the filter looks back in the current row
const STEP: f32 = 0.04; // how eagerly it learns

const LEVELS: usize = 96;
#[repr(C)]
struct OurModels {
    by_level: [Cdf16; LEVELS],   // error size expected from all neighbours
    by_pair: [Cdf16; 256],       // sizes of the errors to the left and above
    by_average: [Cdf16; LEVELS], // average over a longer time
    escape: [Cdf16; 2],          // how many more bits an error needs that does not fit its symbol
}
unsafe impl Models for OurModels {}

/// 4 * log2(x), roughly: bit width and the two bits below the highest one
#[inline(always)]
fn level(x: u32) -> usize {
    let v = x | 4;
    let top = log2_floor(v);
    ((top - 2) * 4 + (v >> (top - 2) & 3)) as usize
}
/// Bits of an error that are noise and go out as they are, by level.
static NOISE_BITS: [u8; LEVELS] = {
    let mut t = [0; LEVELS];
    let mut l = 0;
    while l < LEVELS {
        // the smallest x with this level, in 1/256 of an error
        let x = ((4 + l as u64 % 4) * (1 << (l / 4))) as f64 / 256.0;
        let mut k = 0;
        while k < 14 && ((2u32 << k) as f64) < x * 0.7 {
            k += 1;
        }
        t[l] = k as u8;
        l += 1;
    }
    t
};

// Layouts
const PICTURE_FIRST: u8 = 0;
const PICTURE_NEXT: u8 = 1;
const SOUND_FIRST: u8 = 2;
const SOUND_NEXT: u8 = 3;

#[inline(always)]
unsafe fn sum(a: __m256) -> f32 {
    let x = _mm_add_ps(_mm256_castps256_ps128(a), _mm256_extractf128_ps::<1>(a));
    let y = _mm_add_ps(x, _mm_movehl_ps(x, x));
    _mm_cvtss_f32(_mm_add_ss(y, _mm_shuffle_ps::<1>(y, y)))
}

/// The filter of one channel in one lane.
#[derive(Clone, Copy)]
struct Filter {
    weight: [__m256; 2],
    recent: [__m256; 2], // the latest samples, newest first; only sound looks at more than the first four
    before: [u32; 2],    // sizes of the last two errors
    average: u32,        // running average of error sizes, times 16
}

/// Everything a lane needs while it works on one row of one channel.
#[derive(Clone, Copy)]
struct Row {
    value: *mut f32, // where the next sample goes
    error: *mut u16,
    other: *const f32, // the previous channel at the same place
    other_error: *const u16,
}

/// Inputs of the filter relative to the last sample, or for another channel relative to its own last one.
#[inline(always)]
unsafe fn look<const L: u8>(f: &Filter, r: &Row, i: usize, row: usize) -> (__m256, __m256, f32) {
    let near = f.recent[0];
    let last = _mm256_cvtss_f32(near);
    let base = _mm256_broadcastss_ps(_mm256_castps256_ps128(near));
    let at = |p: *const f32| p.cast::<u8>();
    let value = r.value.cast_const();
    if L == PICTURE_FIRST || L == PICTURE_NEXT {
        // above, from three to the left to four to the right
        let a = _mm256_sub_ps(load(at(value.add(i).sub(row + 3))), base);
        let left = _mm_sub_ps(_mm256_castps256_ps128(near), _mm256_castps256_ps128(base));
        let more = if L == PICTURE_FIRST {
            _mm_sub_ps(load(at(value.add(i).sub(2 * row + 1))), _mm256_castps256_ps128(base))
        } else {
            _mm_sub_ps(load(at(r.other.add(i))), _mm_set1_ps(*r.other.add(i).sub(1)))
        };
        (a, _mm256_insertf128_ps::<1>(_mm256_castps128_ps256(left), more), last)
    } else {
        let a = _mm256_sub_ps(near, base);
        let b = if L == SOUND_FIRST {
            _mm256_sub_ps(f.recent[1], base)
        } else {
            _mm256_sub_ps(load(at(r.other.add(i).sub(2))), _mm256_set1_ps(*r.other.add(i).sub(1)))
        };
        (a, b, last)
    }
}
/// Error sizes nearby: weighted sum of five neighbours, 9 parts in all, and the one that counts most besides the last.
#[inline(always)]
unsafe fn nearby<const L: u8>(f: &Filter, r: &Row, i: usize, row: usize) -> (u32, u32) {
    let at = |p: *const u16| u32::from(*p);
    if L == PICTURE_FIRST || L == PICTURE_NEXT {
        let up = r.error.add(i).sub(row).cast_const();
        (3 * f.before[0] + f.before[1] + 3 * at(up) + at(up.sub(1)) + at(up.add(1)), at(up))
    } else if L == SOUND_NEXT {
        let p = r.other_error.add(i);
        (3 * f.before[0] + 2 * f.before[1] + 2 * at(p) + at(p.sub(1)) + at(p.add(1)), at(p))
    } else {
        (5 * f.before[0] + 4 * f.before[1], f.before[1])
    }
}

/// Codes sample i of a row. `Io` knows the sample when encoding and finds it out when decoding.
#[inline(always)]
unsafe fn code<const L: u8, I: Io>(
    io: &mut I, lane: usize, m: *mut OurModels, mixing: *mut Weights<3>, f: &mut Filter, r: &Row, i: usize, row: usize,
    highest: i32,
) {
    let (a, b, last) = look::<L>(f, r, i, row);
    let guess = last + sum(_mm256_add_ps(_mm256_mul_ps(a, f.weight[0]), _mm256_mul_ps(b, f.weight[1])));
    let step = STEP / (4.0 + sum(_mm256_add_ps(_mm256_mul_ps(a, a), _mm256_mul_ps(b, b))));
    let within = _mm_min_ss(_mm_max_ss(_mm_set_ss(guess), _mm_set_ss(-1.0)), _mm_set_ss(65536.0));
    let predicted = _mm_cvtss_si32(within).max(0).min(highest);

    let (near, second) = nearby::<L>(f, r, i, row);
    let expected = (near * 16 + f.average * 6) * 17 / 16; // in 1/256
    let l1 = level(expected).min(LEVELS - 1);
    let l3 = level(f.average).min(LEVELS - 1);
    let k = u32::from(*NOISE_BITS.get_unchecked(l1));
    let width = |x: u32| (32 - x.leading_zeros()).min(15) as usize;
    let c1: *mut Cdf16 = (&raw mut (*m).by_level).cast::<Cdf16>().add(l1);
    let c2: *mut Cdf16 = (&raw mut (*m).by_pair).cast::<Cdf16>().add(width(f.before[0]) << 4 | width(second));
    let c3: *mut Cdf16 = (&raw mut (*m).by_average).cast::<Cdf16>().add(l3);
    let models: [*const Cdf16; 3] = [c1, c2, c3];
    let w = &mut *mixing.add(l1 >> 2);
    let dist = mix(models, w);

    let (x, symbol) = io.sample(lane, dist, m, predicted, k, highest, i);
    let size = (x - predicted).unsigned_abs();
    if i % 8 == 0 {
        w.learn::<5>(models, symbol);
    }
    adapt_warm::<7>(&mut *c1, symbol);
    adapt_warm::<6>(&mut *c2, symbol);
    adapt_warm::<7>(&mut *c3, symbol);

    let now = x as f32;
    let gain = _mm256_set1_ps((now - guess) * step);
    f.weight[0] = _mm256_add_ps(f.weight[0], _mm256_mul_ps(gain, a));
    f.weight[1] = _mm256_add_ps(f.weight[1], _mm256_mul_ps(gain, b));
    // make room for the new sample at the front
    let back = _mm256_setr_epi32(7, 0, 1, 2, 3, 4, 5, 6);
    let moved = _mm256_permutevar8x32_ps(f.recent[0], back);
    if L == SOUND_FIRST {
        f.recent[1] = _mm256_blend_ps::<1>(_mm256_permutevar8x32_ps(f.recent[1], back), moved);
    }
    f.recent[0] = _mm256_blend_ps::<1>(moved, _mm256_castps128_ps256(_mm_set_ss(now)));
    *r.value.add(i) = now;
    *r.error.add(i) = size as u16;
    f.average = f.average.wrapping_add(size.wrapping_sub(f.average >> 4));
    f.before[1] = f.before[0];
    f.before[0] = size;
}

// ---- the two directions

/// What both know about where samples lie in memory.
#[derive(Clone, Copy)]
struct Place {
    stride: usize, // bytes between samples of a channel
    wide: bool,
    big: bool,
    flip: u32, // turns two's complement into numbers from zero up
}
impl Place {
    fn new(s: &Shape) -> Self {
        Self {
            stride: usize::from(s.width) * usize::from(s.channels),
            wide: s.width == 2,
            big: s.big,
            flip: match (s.negative, s.width) {
                (false, _) => 0,
                (_, 2) => 0x8000,
                _ => 0x80,
            },
        }
    }
}

trait Io {
    fn stride(&self) -> usize;
    unsafe fn go_to(&mut self, lane: usize, byte: usize);
    unsafe fn overrun(&self) -> bool;
    unsafe fn begin_segment(&mut self) -> bool;
    unsafe fn end_segment(&mut self) -> bool;
    /// The sample and the symbol for its error.
    unsafe fn sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, highest: i32, i: usize,
    ) -> (i32, u32);
}

struct Encoder {
    place: Place,
    data: *const u8,
    out: *mut u8,
    out_end: *mut u8,
    coded: *mut Coded,
    stream_end: *mut u8,
    from: [*const u8; LANES], // first sample of the row
    sink: Collector<STATES>,
}
impl Io for Encoder {
    fn stride(&self) -> usize {
        self.place.stride
    }
    unsafe fn go_to(&mut self, lane: usize, byte: usize) {
        self.from[lane] = self.data.add(byte);
    }
    #[inline(always)]
    unsafe fn overrun(&self) -> bool {
        false
    }
    unsafe fn begin_segment(&mut self) -> bool {
        self.sink.start(self.coded);
        true
    }
    unsafe fn end_segment(&mut self) -> bool {
        let first = self.sink.flush(self.stream_end);
        let size = self.stream_end.offset_from(first) as usize;
        if (self.out_end.offset_from(self.out) as usize) < size + 3 {
            return false;
        }
        *self.out = size as u8;
        *self.out.add(1) = (size >> 8) as u8;
        *self.out.add(2) = (size >> 16) as u8;
        core::ptr::copy_nonoverlapping(first, self.out.add(3), size);
        self.out = self.out.add(size + 3);
        true
    }
    #[inline(always)]
    unsafe fn sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, highest: i32, i: usize,
    ) -> (i32, u32) {
        let p = self.from[lane].add(i * self.place.stride);
        let v = if !self.place.wide {
            u32::from(*p)
        } else if self.place.big {
            u32::from(*p) << 8 | u32::from(*p.add(1))
        } else {
            u32::from(load::<u16>(p))
        };
        let x = (v ^ self.place.flip) as i32;
        // errors wrap around, which keeps them inside the range of a sample
        let half = (highest + 1) / 2;
        let mut off = x - predicted;
        off = if off >= half {
            off - highest - 1
        } else if off < -half {
            off + highest + 1
        } else {
            off
        };
        let q = off >> k;
        let symbol = (q + 8).clamp(0, 15) as u32;
        self.sink.put_in(2 * lane, dist, symbol);
        if unlikely(symbol == 0 || symbol == 15) {
            let more = (if symbol != 0 { q - 7 } else { -8 - q }) as u32 + 1;
            let bits = log2_floor(more).min(15);
            let c = &mut (*m).escape[(symbol & 1) as usize];
            self.sink.put_in(2 * lane, alone(c), bits);
            adapt_warm::<5>(c, bits);
            self.sink.bits_in(2 * lane + 1, more & ((1 << bits) - 1), bits);
        }
        if k != 0 {
            self.sink.bits_in(2 * lane + 1, off as u32 & ((1 << k) - 1), k);
        }
        (x, symbol)
    }
}

struct Decoder {
    place: Place,
    data: *mut u8,
    input: *const u8,
    input_end: *const u8,
    to: [*mut u8; LANES],
    source: RansReader<STATES>,
}
impl Io for Decoder {
    fn stride(&self) -> usize {
        self.place.stride
    }
    unsafe fn go_to(&mut self, lane: usize, byte: usize) {
        self.to[lane] = self.data.add(byte);
    }
    #[inline(always)]
    unsafe fn overrun(&self) -> bool {
        self.source.overrun()
    }
    unsafe fn begin_segment(&mut self) -> bool {
        let left = self.input_end.offset_from(self.input) as usize;
        if left < 3 {
            return false;
        }
        let p = self.input;
        let size = usize::from(*p) | usize::from(*p.add(1)) << 8 | usize::from(*p.add(2)) << 16;
        let p = p.add(3);
        if left - 3 < size || !self.source.init(p, p.add(size)) {
            return false;
        }
        self.input = p.add(size);
        true
    }
    unsafe fn end_segment(&mut self) -> bool {
        self.source.finished_cleanly()
    }
    #[inline(always)]
    unsafe fn sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, highest: i32, i: usize,
    ) -> (i32, u32) {
        let symbol = self.source.decode_in(2 * lane, dist);
        let mut q = symbol as i32 - 8;
        if unlikely(symbol == 0 || symbol == 15) {
            let c = &mut (*m).escape[(symbol & 1) as usize];
            let bits = self.source.decode_in(2 * lane, alone(c));
            adapt_warm::<5>(c, bits);
            let more = ((1 << bits | self.source.bits_in(2 * lane + 1, bits)) - 1) as i32;
            q = if symbol != 0 { 7 + more } else { -8 - more };
        }
        let off = ((q as u32) << k | self.source.bits_in(2 * lane + 1, k)) as i32;
        let x = predicted.wrapping_add(off) & highest;
        let p = self.to[lane].add(i * self.place.stride);
        let v = x as u32 ^ self.place.flip;
        if !self.place.wide {
            *p = v as u8;
        } else if self.place.big {
            store(p, (v as u16).swap_bytes());
        } else {
            store(p, v as u16);
        }
        (x, symbol)
    }
}

/// Recent samples of all channels in one lane. Rows move through a window that slides when it is full.
struct History {
    value: *mut f32,
    error: *mut u16,
    keep: usize, // samples of the past that stay, and room for all, per channel
    size: usize,
    pos: usize, // where the current row begins
}
impl History {
    unsafe fn next_row(&mut self, row: usize, channels: usize) {
        self.pos += row;
        if self.pos + row + REACH <= self.size {
            return;
        }
        for c in 0..channels {
            let (v, e) = (self.value.add(c * self.size), self.error.add(c * self.size));
            core::ptr::copy(v.add(self.pos - self.keep), v, self.keep);
            core::ptr::copy(e.add(self.pos - self.keep), e, self.keep);
        }
        self.pos = self.keep;
    }
    unsafe fn at(&self, channel: usize) -> Row {
        let value = self.value.add(channel * self.size + self.pos);
        let error = self.error.add(channel * self.size + self.pos);
        Row { value, error, other: value.wrapping_sub(self.size), other_error: error.wrapping_sub(self.size) }
    }
}

struct Plan {
    head: usize, // bytes before the first and after the last sample, stored as they are
    tail: usize,
    frames: usize, // samples per channel
    row: usize,    // samples per channel in a row
    half: usize,   // rows in each lane; what is left over continues the second lane
    keep: usize,   // samples of the past that are needed
    window: usize, // room for samples
}
impl Plan {
    fn new(n: usize, s: &Shape) -> Self {
        let frame = usize::from(s.width) * usize::from(s.channels);
        let head = (s.skip as usize).min(n);
        let frames = (n - head) / frame;
        let row = (if s.row != 0 { s.row } else { SOUND_CHUNK }) as usize;
        let keep = if s.row != 0 { 2 * row + REACH } else { REACH };
        Self {
            head,
            tail: n - head - frames * frame,
            frames,
            row,
            half: frames / row / 2,
            keep,
            window: keep + (4 * row).max(16384) + REACH,
        }
    }
}

struct Coding<'a, I: Io> {
    io: I,
    shape: &'a Shape,
    plan: Plan,
    models: *mut OurModels,
    mixing: [[Weights<3>; LEVELS / 4]; LANES],
    filters: [[Filter; MAX_CHANNELS]; LANES],
    history: [History; LANES],
    since: usize, // samples in the current segment
}
impl<'a, I: Io> Coding<'a, I> {
    unsafe fn new(io: I, shape: &'a Shape, plan: Plan, ws: &mut Workspace) -> Self {
        ws.models.resize(OurModels::COUNT);
        let models = ws.models.mut_ptr().cast::<OurModels>();
        (*models).reset();
        let none = _mm256_setzero_ps();
        let mut filter = Filter { weight: [none; 2], recent: [none; 2], before: [0; 2], average: 0 };
        if shape.row != 0 {
            filter.weight[0] = _mm256_setr_ps(0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0); // half way between left and above
        }
        let lane = plan.window * usize::from(shape.channels);
        ws.values.resize(LANES * lane);
        ws.values.fill_with_zeros();
        ws.errors.resize(LANES * lane);
        ws.errors.fill_with_zeros();
        let (value, error) = (ws.values.mut_ptr(), ws.errors.mut_ptr());
        let history = core::array::from_fn(|l| History {
            value: value.add(l * lane),
            error: error.add(l * lane),
            keep: plan.keep,
            size: plan.window,
            pos: plan.keep,
        });
        Self {
            io,
            shape,
            plan,
            models,
            mixing: [[Weights::new(); LEVELS / 4]; LANES],
            filters: [[filter; MAX_CHANNELS]; LANES],
            history,
            since: 0,
        }
    }

    unsafe fn row<const L: u8, const FIRST: usize, const SECOND: usize>(
        &mut self, channel: usize, count: usize,
    ) -> bool {
        let highest = if self.shape.width == 1 { 0xff } else { 0xffff };
        let distance = self.shape.row as usize;
        // copies, so that the compiler knows nothing else changes them
        let (mut a, mut b) = (self.filters[FIRST][channel], self.filters[SECOND][channel]);
        let (ra, rb) = (self.history[FIRST].at(channel), self.history[SECOND].at(channel));
        let m = self.models;
        let mixing: [*mut Weights<3>; 2] = [self.mixing[FIRST].as_mut_ptr(), self.mixing[SECOND].as_mut_ptr()];
        for i in 0..count {
            code::<L, I>(&mut self.io, FIRST, m, mixing[0], &mut a, &ra, i, distance, highest);
            if FIRST != SECOND {
                code::<L, I>(&mut self.io, SECOND, m, mixing[1], &mut b, &rb, i, distance, highest);
            }
            if unlikely(self.io.overrun()) {
                return false;
            }
        }
        self.filters[FIRST][channel] = a;
        if FIRST != SECOND {
            self.filters[SECOND][channel] = b;
        }
        // the next channel may look a little beyond the end of the row
        for r in [&ra, &rb] {
            for i in count..count + 8 {
                *r.value.add(i) = *r.value.add(count - 1);
                *r.error.add(i) = *r.error.add(count - 1);
            }
        }
        self.since += if FIRST != SECOND { 2 * count } else { count };
        if self.since < SEGMENT {
            return true;
        }
        self.since = 0;
        self.io.end_segment() && self.io.begin_segment()
    }

    /// One row of all channels in one or both lanes, beginning at the given samples.
    unsafe fn rows<const FIRST: usize, const SECOND: usize>(
        &mut self, first: usize, second: usize, count: usize,
    ) -> bool {
        let channels = usize::from(self.shape.channels);
        for c in 0..channels {
            let begin = self.plan.head + c * usize::from(self.shape.width);
            let stride = self.io.stride();
            self.io.go_to(FIRST, begin + first * stride);
            self.io.go_to(SECOND, begin + second * stride);
            let good = match (self.shape.row != 0, c == 0) {
                (true, true) => self.row::<PICTURE_FIRST, FIRST, SECOND>(c, count),
                (true, false) => self.row::<PICTURE_NEXT, FIRST, SECOND>(c, count),
                (false, true) => self.row::<SOUND_FIRST, FIRST, SECOND>(c, count),
                (false, false) => self.row::<SOUND_NEXT, FIRST, SECOND>(c, count),
            };
            if !good {
                return false;
            }
        }
        self.history[FIRST].next_row(count, channels);
        if FIRST != SECOND {
            self.history[SECOND].next_row(count, channels);
        }
        true
    }

    unsafe fn run(&mut self) -> bool {
        if !self.io.begin_segment() {
            return false;
        }
        let row = self.plan.row;
        let middle = self.plan.half * row;
        for r in 0..self.plan.half {
            crate::base::pool::cancel_point();
            if !self.rows::<0, 1>(r * row, middle + r * row, row) {
                return false;
            }
        }
        let mut at = 2 * middle;
        while at < self.plan.frames {
            crate::base::pool::cancel_point();
            let count = row.min(self.plan.frames - at);
            if !self.rows::<1, 1>(at, at, count) {
                return false;
            }
            at += count;
        }
        self.io.end_segment()
    }
}

/// Codes data[0, n) into out and returns the number of bytes used, or 0 when the result would not fit the bound.
///
/// # Safety
/// `out` has at least bound(n) bytes.
pub unsafe fn encode(data: *const u8, n: usize, shape: &Shape, out: *mut u8, ws: &mut Workspace) -> usize {
    if n == 0 || n > MAX_BLOCK || !shape.valid() {
        return 0;
    }
    let plan = Plan::new(n, shape);
    // a sample takes at most a symbol, an escape and two groups of plain bits
    ws.coded.resize((SEGMENT + 2 * plan.row) * 4 + 16);
    ws.stream.resize(Collector::<STATES>::worst_bytes(ws.coded.len()));
    core::ptr::copy_nonoverlapping(data, out, plan.head);
    core::ptr::copy_nonoverlapping(data.add(n - plan.tail), out.add(plan.head), plan.tail);
    let io = Encoder {
        place: Place::new(shape),
        data,
        out: out.add(plan.head + plan.tail),
        out_end: out.add(bound(n)),
        coded: ws.coded.mut_ptr(),
        stream_end: ws.stream.mut_ptr().add(ws.stream.len()),
        from: [data; LANES],
        sink: Collector::default(),
    };
    let mut coding = Coding::new(io, shape, plan, ws);
    if coding.run() { coding.io.out.offset_from(out) as usize } else { 0 }
}

/// Restores exactly n bytes and writes nothing past them. False when the input is damaged.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `out` has n bytes.
pub unsafe fn decode(input: *const u8, size: usize, out: *mut u8, n: usize, shape: &Shape, ws: &mut Workspace) -> bool {
    if n == 0 || n > MAX_BLOCK || !shape.valid() {
        return false;
    }
    let plan = Plan::new(n, shape);
    let plain = plan.head + plan.tail;
    if size < plain {
        return false;
    }
    core::ptr::copy_nonoverlapping(input, out, plan.head);
    core::ptr::copy_nonoverlapping(input.add(plan.head), out.add(n - plan.tail), plan.tail);
    let io = Decoder {
        place: Place::new(shape),
        data: out,
        input: input.add(plain),
        input_end: input.add(size),
        to: [out; LANES],
        source: RansReader::default(),
    };
    let mut coding = Coding::new(io, shape, plan, ws);
    coding.run() && coding.io.input == coding.io.input_end
}
