//! Codec for rows of numbers that change smoothly: sound, uncompressed pictures, measurements.
//!
//! Every sample is predicted from its neighbours by a small linear filter that tunes itself while it runs. What
//! remains, the prediction error, is coded with models chosen by how large the errors nearby were. This is far denser
//! than looking for repeated bytes, which noise destroys, and quicker than sorting.
//!
//! Numbers of one and two bytes are what most data has. Those of three and four, and floats, take a way of their own (`Wide`): only their
//! upper 24 bits are predicted.
mod guess;
mod learn;
mod wide;

use core::arch::x86_64::*;

pub use guess::{Guess, guess};

use learn::{BLOCK, Equations, OTHER, OWN, Sums, TAPS};
use wide::{Exceptions, Wide};

use super::Vintage;
use super::cdf::*;
use crate::base::{Buffer, load, log2_floor, store, unlikely};

pub const MAX_BLOCK: usize = 1 << 26;
pub const MAX_CHANNELS: usize = 8;
pub const MIN_ROW: u32 = 32;
pub const MAX_ROW: u32 = 1 << 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Shape {
    /// Bytes per sample, 1 to 4.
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
    /// Floats of four bytes.
    pub float: bool,
    /// Of samples with three and four bytes: so many of the lowest bits are always zero. Floats become whole numbers when they are doubled so
    /// many times ...
    pub scale: i8,
    /// ... or have something behind the point even then.
    pub rest: bool,
    /// Or all of them are multiples of this one, given as the bits of an `f64`. 0: they are not.
    pub gain: u64,
}
impl Default for Shape {
    fn default() -> Self {
        let (width, channels) = (2, 1);
        let (big, negative, float, rest) = (false, false, false, false);
        Self { width, big, negative, channels, row: 0, skip: 0, float, scale: 0, rest, gain: 0 }
    }
}
impl Shape {
    pub fn valid(&self) -> bool {
        let numbers = match (self.width, self.float) {
            (1 | 2, false) => self.scale == 0 && !self.rest,
            (3 | 4, false) => self.row == 0 && (0..8 * self.width as i8).contains(&self.scale) && !self.rest,
            (4, true) => {
                let gain = f64::from_bits(self.gain);
                let whole = self.scale == 0 && !self.rest && (1e-30..=1e30).contains(&gain);
                self.row == 0 && self.negative && (-100..=100).contains(&self.scale) && (self.gain == 0 || whole)
            }
            _ => false,
        };
        numbers
            && (self.float || self.gain == 0)
            && (1..=MAX_CHANNELS as u8).contains(&self.channels)
            && (self.row == 0 || (MIN_ROW..=MAX_ROW).contains(&self.row))
            && self.skip < 64
    }
    /// The same samples, wherever they begin and whatever else is known.
    pub fn is_like(&self, other: &Self) -> bool {
        let kind = |s: &Self| (s.width, s.channels, s.big, s.float);
        kind(self) == kind(other)
    }
    fn is_wide(&self) -> bool {
        self.width > 2
    }
    /// The same samples, seen from `to` instead of `at`.
    pub fn from(&self, at: usize, to: usize) -> Self {
        let frame = usize::from(self.width) * usize::from(self.channels);
        // whole samples more, so that there is something to go back
        self.moved(to + at.next_multiple_of(frame) - at)
    }
    /// The same samples from so many bytes further on.
    pub fn moved(&self, by: usize) -> Self {
        let frame = usize::from(self.width) * usize::from(self.channels);
        let skip = match (self.skip as usize).checked_sub(by) {
            Some(skip) => skip,
            None => (frame - (by - self.skip as usize) % frame) % frame,
        };
        Self { skip: skip as u32, ..*self }
    }
    /// Finds out what all samples have in common, if they have three or four bytes. It has to hold for everything that is coded with this
    /// shape. False if they are no such numbers after all.
    pub fn settle(&mut self, data: &[u8]) -> bool {
        !self.is_wide() || wide::settle(self, data)
    }
}

#[derive(Default)]
pub struct Workspace {
    values: Buffer<f32>, // recent samples, channel by channel
    errors: Buffer<u16>, // sizes of their prediction errors
    wide_errors: Buffer<u32>,
    sums: Buffer<Sums>,
    equations: Buffer<Equations>,
    coded: Buffer<Coded>,
    stream: Buffer<u8>,
    models: Buffer<Cdf16>,
}

/// Worst case size of `encode()` output for n input bytes.
pub const fn bound(n: usize) -> usize {
    3 * n + 4096
}

// Two stretches of the block are coded in turns, one sample each, which gives the processor two independent chains of
// work. Each has a rANS state for what is modelled and one for the noise below it. The models are shared.
const LANES: usize = 2;
const STATES: usize = 4;
const SOUND_CHUNK: u32 = 4096; // sound is coded channel after channel in chunks of this many samples
const SEGMENT: usize = 32 * 1024; // samples between two starts of the coder
const REACH: usize = 32; // how far filters look back in the current row, and more
const BEYOND: usize = 8; // and how far beyond its end into that of the channel before
// how eagerly it learns
const STEP: f32 = 0.04;
const STEP_BEHIND: f32 = 0.05;

const LEVELS: usize = 128;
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
static NOISE_BITS: [u8; LEVELS] = noise_bits(14);
static WIDE_NOISE_BITS: [u8; LEVELS] = noise_bits(24);
const fn noise_bits(most: usize) -> [u8; LEVELS] {
    let mut t = [0; LEVELS];
    let mut l = 0;
    while l < LEVELS {
        // the smallest x with this level, in 1/256 of an error
        let x = ((4 + l as u64 % 4) * (1 << (l / 4))) as f64 / 256.0;
        let mut k = 0;
        while k < most && ((2u32 << k) as f64) < x * 0.7 {
            k += 1;
        }
        t[l] = k as u8;
        l += 1;
    }
    t
}

/// How the size of an error is kept.
pub trait Size: Copy {
    const WIDE: bool;
    fn of(size: u32) -> Self;
    fn get(self) -> u32;
}
impl Size for u16 {
    const WIDE: bool = false;
    #[inline(always)]
    fn of(size: u32) -> Self {
        size as Self
    }
    #[inline(always)]
    fn get(self) -> u32 {
        self.into()
    }
}
impl Size for u32 {
    const WIDE: bool = true;
    #[inline(always)]
    fn of(size: u32) -> Self {
        size
    }
    #[inline(always)]
    fn get(self) -> u32 {
        self
    }
}

// Layouts: the first channel, and those that have one before
const PICTURE_FIRST: u8 = 0;
const PICTURE_NEXT: u8 = 1;
/// Sound up to Furl 1.4.
const OLD_FIRST: u8 = 2;
const OLD_NEXT: u8 = 3;
const SOUND_FIRST: u8 = 4;
const SOUND_NEXT: u8 = 5;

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
    recent: [__m256; 3], // the latest samples, newest first; only sound looks at more than the first four
    before: [u32; 2],    // sizes of the last two errors
    average: u32,        // running average of error sizes, times 16
    ahead: Ahead,
}
/// Sound has a filter in front of that, which is worked out anew for every block of samples. The other one tunes itself to what this one leaves.
#[derive(Clone, Copy)]
struct Ahead {
    weight: [__m256; 3],
    /// All inputs are taken relative to the last sample, or to the one of the other channel at the same place, and these stand for what that leaves out.
    level: f32,
    other_level: f32,
    left: [__m256; 2],
}
impl Ahead {
    /// The last sample comes again.
    unsafe fn new() -> Self {
        let none = _mm256_setzero_ps();
        Self { weight: [none; 3], level: 0.0, other_level: 0.0, left: [none; 2] }
    }
    fn set(&mut self, w: &learn::Row, stereo: bool) {
        let own = if stereo { OWN } else { TAPS };
        let sum = |w: &[f64]| w.iter().fold(0.0, |all, w| all + w);
        (self.level, self.other_level) = ((sum(&w[..own]) - 1.0) as f32, sum(&w[own..]) as f32);
        let mut v = w.map(|w| w as f32);
        if stereo {
            // these lie the other way round in memory
            v[OWN..].reverse();
        }
        let (parts, _) = v.as_chunks::<8>();
        for (to, from) in self.weight.iter_mut().zip(parts) {
            *to = unsafe { _mm256_loadu_ps(from.as_ptr()) };
        }
    }
    /// The next sample relative to the last one.
    #[inline(always)]
    unsafe fn guess<const L: u8, E>(&self, f: &Filter, r: &Row<E>, i: usize) -> f32 {
        let last = _mm256_broadcastss_ps(_mm256_castps256_ps128(f.recent[0]));
        let part = |k: usize| _mm256_mul_ps(_mm256_sub_ps(f.recent[k], last), self.weight[k]);
        let own = _mm256_add_ps(part(0), part(1));
        let level = _mm256_cvtss_f32(last) * self.level;
        if L == SOUND_FIRST {
            return sum(_mm256_add_ps(own, part(2))) + level;
        }
        let same = *r.other.add(i).sub(1);
        let other: __m256 = load(r.other.add(i + 1 + learn::AHEAD).sub(OTHER).cast());
        let other = _mm256_mul_ps(_mm256_sub_ps(other, _mm256_set1_ps(same)), self.weight[2]);
        sum(_mm256_add_ps(own, other)) + (level + same * self.other_level)
    }
}
/// The same numbers one place further back, with a new one in front.
#[inline(always)]
unsafe fn push<const N: usize>(list: &mut [__m256; N], count: usize, new: f32) {
    let back = _mm256_setr_epi32(7, 0, 1, 2, 3, 4, 5, 6);
    let mut from = _mm256_castps128_ps256(_mm_set_ss(new));
    for v in &mut list[..count] {
        let moved = _mm256_permutevar8x32_ps(*v, back);
        *v = _mm256_blend_ps::<1>(moved, from);
        from = moved;
    }
}

/// Everything a lane needs while it works on one row of one channel.
#[derive(Clone, Copy)]
struct Row<E> {
    value: *mut f32, // where the next sample goes
    error: *mut E,
    other: *const f32, // the previous channel at the same place
    other_error: *const E,
}

/// Inputs of the filter relative to the last sample, or for another channel relative to its own last one.
#[inline(always)]
unsafe fn look<const L: u8, E: Size>(f: &Filter, r: &Row<E>, i: usize, row: usize) -> (__m256, __m256, f32) {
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
        let b = if L == OLD_FIRST {
            _mm256_sub_ps(f.recent[1], base)
        } else {
            _mm256_sub_ps(load(at(r.other.add(i).sub(2))), _mm256_set1_ps(*r.other.add(i).sub(1)))
        };
        (a, b, last)
    }
}
/// Error sizes nearby: weighted sum of five neighbours, 9 parts in all, and the one that counts most besides the last.
#[inline(always)]
unsafe fn nearby<const L: u8, E: Size>(f: &Filter, r: &Row<E>, i: usize, row: usize) -> (u32, u32) {
    let at = |p: *const E| (*p).get();
    if L == PICTURE_FIRST || L == PICTURE_NEXT {
        let up = r.error.add(i).sub(row).cast_const();
        (3 * f.before[0] + f.before[1] + 3 * at(up) + at(up.sub(1)) + at(up.add(1)), at(up))
    } else if L == OLD_NEXT || L == SOUND_NEXT {
        let p = r.other_error.add(i);
        (3 * f.before[0] + 2 * f.before[1] + 2 * at(p) + at(p.sub(1)) + at(p.add(1)), at(p))
    } else {
        (5 * f.before[0] + 4 * f.before[1], f.before[1])
    }
}

/// Codes sample i of a row. `Io` knows the sample when encoding and finds it out when decoding.
#[inline(always)]
unsafe fn code<const L: u8, I: Io, E: Size>(
    io: &mut I, lane: usize, m: *mut OurModels, mixing: *mut Weights<3>, f: &mut Filter, r: &Row<E>, i: usize,
    row: usize, highest: i32,
) {
    let is_sound = L == SOUND_FIRST || L == SOUND_NEXT;
    let (a, b, last, ahead);
    if is_sound {
        (a, b, last) = (f.ahead.left[0], f.ahead.left[1], _mm256_cvtss_f32(f.recent[0]));
        ahead = f.ahead.guess::<L, E>(f, r, i);
    } else {
        (a, b, last) = look::<L, E>(f, r, i, row);
        ahead = 0.0;
    }
    let behind = sum(_mm256_add_ps(_mm256_mul_ps(a, f.weight[0]), _mm256_mul_ps(b, f.weight[1])));
    let guess = last + if is_sound { ahead + behind } else { behind };
    let energy = sum(_mm256_add_ps(_mm256_mul_ps(a, a), _mm256_mul_ps(b, b)));
    let step = if is_sound { STEP_BEHIND / (1.0 + energy) } else { STEP / (4.0 + energy) };
    let (lowest, most) = if E::WIDE { (-highest, highest as f32) } else { (0, 65536.0) };
    let least = if E::WIDE { -most } else { -1.0 };
    let within = _mm_min_ss(_mm_max_ss(_mm_set_ss(guess), _mm_set_ss(least)), _mm_set_ss(most));
    let predicted = _mm_cvtss_si32(within).max(lowest).min(highest);

    let (near, second) = nearby::<L, E>(f, r, i, row);
    let (l1, k);
    if E::WIDE {
        // in 1/256, which takes more than 32 bits
        let expected = (u64::from(near) * 16 + u64::from(f.average) * 6) * 17 / 16;
        let more = 32u32.saturating_sub(expected.leading_zeros());
        l1 = (level((expected >> more) as u32) + 4 * more as usize).min(LEVELS - 1);
        k = u32::from(*WIDE_NOISE_BITS.get_unchecked(l1));
    } else {
        let expected = (near * 16 + f.average * 6) * 17 / 16;
        l1 = level(expected).min(LEVELS - 1);
        k = u32::from(*NOISE_BITS.get_unchecked(l1));
    }
    let l3 = level(f.average).min(LEVELS - 1);
    let bits = |x: u32| 32 - x.leading_zeros();
    let width = |x: u32| {
        // against what is usual here, or as it is
        let relative = E::WIDE || is_sound;
        let n = if relative { (bits(x) + 8).saturating_sub(bits(f.average >> 4)) } else { bits(x) };
        n.min(15) as usize
    };
    let c1: *mut Cdf16 = (&raw mut (*m).by_level).cast::<Cdf16>().add(l1);
    let c2: *mut Cdf16 = (&raw mut (*m).by_pair).cast::<Cdf16>().add(width(f.before[0]) << 4 | width(second));
    let c3: *mut Cdf16 = (&raw mut (*m).by_average).cast::<Cdf16>().add(l3);
    let models: [*const Cdf16; 3] = [c1, c2, c3];
    let w = &mut *mixing.add(l1 >> 2);
    let dist = mix(models, w);

    let (x, symbol) = if E::WIDE {
        io.wide_sample(lane, dist, m, predicted, k, i)
    } else {
        io.sample(lane, dist, m, predicted, k, highest, i)
    };
    let size = x.wrapping_sub(predicted).unsigned_abs();
    if i % 8 == 0 {
        w.learn::<5>(models, symbol);
    }
    adapt_warm::<7>(&mut *c1, symbol);
    adapt_warm::<6>(&mut *c2, symbol);
    adapt_warm::<7>(&mut *c3, symbol);

    let now = x as f32;
    if is_sound {
        // what the first filter has left; whatever happens, it is a number
        let left = _mm_set_ss((now - last) - ahead);
        let left = _mm_cvtss_f32(_mm_max_ss(_mm_min_ss(left, _mm_set_ss(1e9)), _mm_set_ss(-1e9)));
        let gain = _mm256_set1_ps((left - behind) * step);
        f.weight[0] = _mm256_add_ps(f.weight[0], _mm256_mul_ps(gain, a));
        f.weight[1] = _mm256_add_ps(f.weight[1], _mm256_mul_ps(gain, b));
        push(&mut f.ahead.left, 2, left);
        push(&mut f.recent, if L == SOUND_FIRST { 3 } else { 2 }, now);
    } else {
        let gain = _mm256_set1_ps((now - guess) * step);
        f.weight[0] = _mm256_add_ps(f.weight[0], _mm256_mul_ps(gain, a));
        f.weight[1] = _mm256_add_ps(f.weight[1], _mm256_mul_ps(gain, b));
        push(&mut f.recent, if L == OLD_FIRST { 2 } else { 1 }, now);
    }
    *r.value.add(i) = now;
    *r.error.add(i) = E::of(size);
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
    larger: Wide,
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
            larger: Wide::new(s),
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
    /// The same for larger ones.
    unsafe fn wide_sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, i: usize,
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
    #[inline(always)]
    unsafe fn wide_sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, i: usize,
    ) -> (i32, u32) {
        let (x, rest) = self.place.larger.get(self.from[lane].add(i * self.place.stride));
        let off = x.wrapping_sub(predicted);
        let q = off >> k;
        let symbol = (q + 8).clamp(0, 15) as u32;
        self.sink.put_in(2 * lane, dist, symbol);
        if unlikely(symbol == 0 || symbol == 15) {
            let more = (if symbol != 0 { q - 7 } else { -8 - q }) as u32 + 1;
            let bits = log2_floor(more);
            let c = &mut (*m).escape[(symbol & 1) as usize];
            self.sink.put_in(2 * lane, alone(c), bits.min(15));
            adapt_warm::<5>(c, bits.min(15));
            if bits >= 15 {
                self.sink.bits_in(2 * lane + 1, bits - 15, 4);
            }
            self.many_bits(2 * lane + 1, more & ((1 << bits) - 1), bits);
        }
        self.many_bits(2 * lane + 1, off as u32 & ((1 << k) - 1), k);
        let n = self.place.larger.rest_of(x);
        self.many_bits(2 * lane + 1, rest, n);
        (x, symbol)
    }
}
impl Encoder {
    /// Up to 30, the lower half first.
    #[inline(always)]
    unsafe fn many_bits(&mut self, state: usize, v: u32, n: u32) {
        let low = n.min(15);
        if low != 0 {
            self.sink.bits_in(state, v & 0x7fff, low);
        }
        if n > 15 {
            self.sink.bits_in(state, v >> 15, n - 15);
        }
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
    #[inline(always)]
    unsafe fn wide_sample(
        &mut self, lane: usize, dist: __m256i, m: *mut OurModels, predicted: i32, k: u32, i: usize,
    ) -> (i32, u32) {
        let symbol = self.source.decode_in(2 * lane, dist);
        let mut q = symbol as i32 - 8;
        if unlikely(symbol == 0 || symbol == 15) {
            let c = &mut (*m).escape[(symbol & 1) as usize];
            let mut bits = self.source.decode_in(2 * lane, alone(c));
            adapt_warm::<5>(c, bits);
            if bits == 15 {
                bits += self.source.bits_in(2 * lane + 1, 4);
            }
            let more = ((1 << bits | self.many_bits(2 * lane + 1, bits)) - 1) as i32;
            q = if symbol != 0 { 7 + more } else { -8 - more };
        }
        let off = ((q as u32) << k | self.many_bits(2 * lane + 1, k)) as i32;
        let place = &self.place.larger;
        let x = place.within(predicted.wrapping_add(off));
        let rest = self.many_bits(2 * lane + 1, place.rest_of(x));
        self.place.larger.put(self.to[lane].add(i * self.place.stride), x, rest);
        (x, symbol)
    }
}
impl Decoder {
    #[inline(always)]
    unsafe fn many_bits(&mut self, state: usize, n: u32) -> u32 {
        let low = if n != 0 { self.source.bits_in(state, n.min(15)) } else { 0 };
        if n > 15 { low | self.source.bits_in(state, n - 15) << 15 } else { low }
    }
}

/// Recent samples of all channels in one lane. Rows move through a window that slides when it is full.
struct History<E> {
    value: *mut f32,
    error: *mut E,
    keep: usize, // samples of the past that stay, and room for all, per channel
    size: usize,
    pos: usize, // where the current row begins
}
impl<E> History<E> {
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
    unsafe fn at(&self, channel: usize) -> Row<E> {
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

struct Coding<'a, I: Io, E: Size> {
    io: I,
    shape: &'a Shape,
    plan: Plan,
    models: *mut OurModels,
    mixing: [[Weights<3>; LEVELS / 4]; LANES],
    filters: [[Filter; MAX_CHANNELS]; LANES],
    history: [History<E>; LANES],
    since: usize,    // samples in the current segment
    sums: *mut Sums, // of every channel in both lanes; only for sound
    equations: *mut Equations,
    vintage: Vintage,
}
impl<'a, I: Io, E: Size> Coding<'a, I, E> {
    /// `errors`: room for sizes of errors, `LANES * plan.window * channels` of them, all zero.
    unsafe fn new(io: I, shape: &'a Shape, plan: Plan, vintage: Vintage, ws: &mut Workspace, errors: *mut E) -> Self {
        ws.models.resize(OurModels::COUNT);
        let models = ws.models.mut_ptr().cast::<OurModels>();
        (*models).reset();
        let none = _mm256_setzero_ps();
        let mut filter =
            Filter { weight: [none; 2], recent: [none; 3], before: [0; 2], average: 0, ahead: Ahead::new() };
        if shape.row != 0 {
            filter.weight[0] = _mm256_setr_ps(0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.0); // half way between left and above
        }
        let lane = plan.window * usize::from(shape.channels);
        ws.values.resize(LANES * lane);
        ws.values.fill_with_zeros();
        let value = ws.values.mut_ptr();
        let mut sums = core::ptr::null_mut();
        if shape.row == 0 && vintage != Vintage::First {
            ws.sums.resize(LANES * usize::from(shape.channels));
            ws.sums.fill_with_zeros();
            sums = ws.sums.mut_ptr();
            ws.equations.resize(1);
        }
        let history = core::array::from_fn(|l| History {
            value: value.add(l * lane),
            error: errors.add(l * lane),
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
            sums,
            equations: ws.equations.mut_ptr(),
            vintage,
        }
    }

    unsafe fn row<const L: u8, const FIRST: usize, const SECOND: usize>(
        &mut self, channel: usize, count: usize,
    ) -> bool {
        let highest = match self.shape.width {
            1 => 0xff,
            2 => 0xffff,
            _ => wide::MOST,
        };
        let distance = self.shape.row as usize;
        // copies, so that the compiler knows nothing else changes them
        let (mut a, mut b) = (self.filters[FIRST][channel], self.filters[SECOND][channel]);
        let (ra, rb) = (self.history[FIRST].at(channel), self.history[SECOND].at(channel));
        let m = self.models;
        let mixing: [*mut Weights<3>; 2] = [self.mixing[FIRST].as_mut_ptr(), self.mixing[SECOND].as_mut_ptr()];
        let is_sound = L == SOUND_FIRST || L == SOUND_NEXT;
        let channels = usize::from(self.shape.channels);
        for from in (0..count).step_by(BLOCK) {
            for i in from..count.min(from + BLOCK) {
                code::<L, I, E>(&mut self.io, FIRST, m, mixing[0], &mut a, &ra, i, distance, highest);
                if FIRST != SECOND {
                    code::<L, I, E>(&mut self.io, SECOND, m, mixing[1], &mut b, &rb, i, distance, highest);
                }
                if unlikely(self.io.overrun()) {
                    return false;
                }
            }
            if is_sound && from + BLOCK <= count {
                let stereo = L == SOUND_NEXT;
                let lanes = [(FIRST, &mut a, &ra), (SECOND, &mut b, &rb)];
                for (lane, f, r) in lanes.into_iter().take(if FIRST != SECOND { 2 } else { 1 }) {
                    let sums = &mut *self.sums.add(lane * channels + channel);
                    sums.add(r.value.add(from), stereo.then(|| r.other.add(from)));
                    if let Some(w) = learn::solve(sums, stereo, &mut *self.equations) {
                        f.ahead.set(&w, stereo);
                    }
                }
            }
        }
        self.filters[FIRST][channel] = a;
        if FIRST != SECOND {
            self.filters[SECOND][channel] = b;
        }
        // the next channel may look a little beyond the end of the row
        for r in [&ra, &rb] {
            for i in count..count + BEYOND {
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
            let good = match (self.shape.row != 0, self.vintage, c == 0) {
                (true, _, true) => self.row::<PICTURE_FIRST, FIRST, SECOND>(c, count),
                (true, _, false) => self.row::<PICTURE_NEXT, FIRST, SECOND>(c, count),
                (_, Vintage::First, true) => self.row::<OLD_FIRST, FIRST, SECOND>(c, count),
                (_, Vintage::First, false) => self.row::<OLD_NEXT, FIRST, SECOND>(c, count),
                (_, _, true) => self.row::<SOUND_FIRST, FIRST, SECOND>(c, count),
                (_, _, false) => self.row::<SOUND_NEXT, FIRST, SECOND>(c, count),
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
            if !self.rows::<0, 1>(r * row, middle + r * row, row) {
                return false;
            }
        }
        let mut at = 2 * middle;
        while at < self.plan.frames {
            let count = row.min(self.plan.frames - at);
            if !self.rows::<1, 1>(at, at, count) {
                return false;
            }
            at += count;
        }
        self.io.end_segment()
    }
}

/// Symbols and groups of plain bits that a sample can take: with an escape, or with that and all that larger ones have.
const fn most_coded(shape: &Shape) -> usize {
    if shape.width > 2 { 10 } else { 4 }
}
/// Goes through all samples. Returns the coder, unless something was wrong.
unsafe fn run<I: Io>(io: I, shape: &Shape, plan: Plan, vintage: Vintage, ws: &mut Workspace) -> Option<I> {
    let room = LANES * plan.window * usize::from(shape.channels);
    if shape.is_wide() {
        ws.wide_errors.resize(room);
        ws.wide_errors.fill_with_zeros();
        let errors = ws.wide_errors.mut_ptr();
        let mut coding = Coding::<I, u32>::new(io, shape, plan, vintage, ws, errors);
        coding.run().then_some(coding.io)
    } else {
        ws.errors.resize(room);
        ws.errors.fill_with_zeros();
        let errors = ws.errors.mut_ptr();
        let mut coding = Coding::<I, u16>::new(io, shape, plan, vintage, ws, errors);
        coding.run().then_some(coding.io)
    }
}

/// Codes data[0, n) into out and returns the number of bytes used, or 0 when the result would not fit the bound or `shape` is not settled.
///
/// # Safety
/// `out` has at least bound(n) bytes.
pub unsafe fn encode(data: *const u8, n: usize, shape: &Shape, out: *mut u8, ws: &mut Workspace) -> usize {
    if n == 0 || n > MAX_BLOCK || !shape.valid() {
        return 0;
    }
    let plan = Plan::new(n, shape);
    ws.coded.resize((SEGMENT + 2 * plan.row) * most_coded(shape) + 16);
    ws.stream.resize(Collector::<STATES>::worst_bytes(ws.coded.len()));
    core::ptr::copy_nonoverlapping(data, out, plan.head);
    core::ptr::copy_nonoverlapping(data.add(n - plan.tail), out.add(plan.head), plan.tail);
    let mut begin = plan.head + plan.tail;
    if shape.is_wide() {
        let samples = core::slice::from_raw_parts(data.add(plan.head), n - begin);
        let Some(exceptions) = Exceptions::find(samples, shape) else { return 0 };
        let list = exceptions.write(shape.width.into());
        if list.len() > n / 2 + 1024 {
            return 0;
        }
        core::ptr::copy_nonoverlapping(list.as_ptr(), out.add(begin), list.len());
        begin += list.len();
    }
    let io = Encoder {
        place: Place::new(shape),
        data,
        out: out.add(begin),
        out_end: out.add(bound(n)),
        coded: ws.coded.mut_ptr(),
        stream_end: ws.stream.mut_ptr().add(ws.stream.len()),
        from: [data; LANES],
        sink: Collector::default(),
    };
    run(io, shape, plan, Vintage::Latest, ws).map_or(0, |io| io.out.offset_from(out) as usize)
}

/// Restores exactly n bytes and writes nothing past them. False when the input is damaged. `vintage`: of what has made it.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `out` has n bytes.
pub unsafe fn decode(
    input: *const u8, size: usize, out: *mut u8, n: usize, shape: &Shape, vintage: Vintage, ws: &mut Workspace,
) -> bool {
    if n == 0 || n > MAX_BLOCK || !shape.valid() {
        return false;
    }
    let plan = Plan::new(n, shape);
    let mut begin = plan.head + plan.tail;
    if size < begin {
        return false;
    }
    core::ptr::copy_nonoverlapping(input, out, plan.head);
    core::ptr::copy_nonoverlapping(input.add(plan.head), out.add(n - plan.tail), plan.tail);
    let (first, bytes) = (plan.head, n - begin);
    let mut exceptions = Exceptions::default();
    if shape.is_wide() {
        let width = usize::from(shape.width);
        let rest = core::slice::from_raw_parts(input.add(begin), size - begin);
        let Some((list, used)) = Exceptions::read(rest, bytes / width, width) else { return false };
        exceptions = list;
        begin += used;
    }
    let io = Decoder {
        place: Place::new(shape),
        data: out,
        input: input.add(begin),
        input_end: input.add(size),
        to: [out; LANES],
        source: RansReader::default(),
    };
    let good = run(io, shape, plan, vintage, ws).is_some_and(|io| io.input == io.input_end);
    if good && shape.is_wide() {
        exceptions.put_back(core::slice::from_raw_parts_mut(out.add(first), bytes), shape.width.into());
    }
    good
}
