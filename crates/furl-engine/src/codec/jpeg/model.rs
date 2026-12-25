//! What is known about the coefficients of a block before they come, and how they are coded with that.
//!
//! First comes the number of the last one, then the inner ones (those that change across and down), then the edges (those that
//! change in one direction only), then the mean. The later ones can be guessed: dots on both sides of a border between two blocks are
//! alike, and with everything else that is known on both sides, each coefficient of an edge is the only thing missing in a sum over the
//! border.
use core::arch::x86_64::*;

use super::bits::{Block, MOST_DC};
use super::head::Steps;
use crate::base::{Buffer, load, log2_floor, store, unlikely};
use crate::codec::cdf::*;

/// Row and column (8 * v + u) of every coefficient in the order of the file.
pub static ORDER: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20, 13, 6, 7, 14, 21,
    28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59, 52, 45, 38, 31, 39, 46, 53, 60, 61, 54,
    47, 55, 62, 63,
];
const fn is_inner(k: usize) -> bool {
    ORDER[k] >= 8 && ORDER[k] % 8 != 0
}
const INNER_COUNT: usize = 49;
const EDGE_COUNT: usize = 14;
/// Numbers of those of one kind, in order, and how many of them there are up to each number.
const fn list<const N: usize>(inner: bool) -> ([u8; N], [u8; 64]) {
    let (mut of, mut until) = ([0; N], [0; 64]);
    let (mut n, mut k) = (0, 1);
    while k < 64 {
        if is_inner(k) == inner {
            of[n] = k as u8;
            n += 1;
        }
        until[k] = n as u8;
        k += 1;
    }
    (of, until)
}
static INNER: ([u8; INNER_COUNT], [u8; 64]) = list(true);
static EDGES: ([u8; EDGE_COUNT], [u8; 64]) = list(false);
/// Where guesses for the edges lie: the first row, then the first column.
static GUESS_AT: [u8; EDGE_COUNT] = {
    let mut t = [0; EDGE_COUNT];
    let mut i = 0;
    while i < EDGE_COUNT {
        let n = ORDER[EDGES.0[i] as usize];
        t[i] = if n < 8 { n } else { 8 + n / 8 };
        i += 1;
    }
    t
};
/// Coefficients next to each inner one that come before it: to the left, above, both, two to the left, two above, and the last one that came.
/// `NONE` if there is none: the mean, whose size nobody writes down.
const NONE: u8 = 0;
static BEFORE: [[u8; 6]; 64] = {
    let mut place = [0; 64];
    let mut k = 0;
    while k < 64 {
        place[ORDER[k] as usize] = k as u8;
        k += 1;
    }
    let mut t = [[NONE; 6]; 64];
    k = 0;
    while k < 64 {
        let n = ORDER[k] as usize;
        let steps = [1, 8, 9, 2, 16];
        let mut i = 0;
        while is_inner(k) && i < 5 {
            let (v, u) = (n / 8, n % 8);
            let (dv, du) = (steps[i] / 8, steps[i] % 8);
            if v > dv && u > du && place[n - steps[i]] < k as u8 {
                t[k][i] = place[n - steps[i]];
            }
            i += 1;
        }
        let mut last = k;
        while is_inner(k) && last > 1 {
            last -= 1;
            if is_inner(last) {
                t[k][5] = last as u8;
                break;
            }
        }
        k += 1;
    }
    t
};
/// Coefficients added up along the borders of a block, each times what its wave has there: by column at the upper and the lower one, by
/// row at the left and the right one.
///
/// They stay in registers. Whoever writes numbers one by one and reads them as a vector waits until all of them are in the cache.
#[derive(Clone, Copy)]
struct Sums {
    upper: __m256,
    lower: __m256,
    left: __m256,
    right: __m256,
}
#[repr(C, align(32))]
struct Masks([[u32; 8]; 8], [[u32; 8]; 2]);
/// One place of a vector; and what turns the signs around where waves of odd number go: they come back upside down at the far side.
static MASK: Masks = {
    let mut t = [[0; 8]; 8];
    let mut i = 0;
    while i < 8 {
        t[i][i] = u32::MAX;
        i += 1;
    }
    Masks(t, [[0; 8], [1 << 31; 8]])
};
impl Sums {
    #[inline(always)]
    unsafe fn new() -> Self {
        let none = _mm256_setzero_ps();
        Self { upper: none, lower: none, left: none, right: none }
    }
    #[inline(always)]
    unsafe fn add(&mut self, scales: &Scales, k: usize, v: f32) {
        let n = usize::from(ORDER[k]);
        let (row, column) = (n / 8 & 7, n % 8);
        let one = |v: f32, at: usize| {
            _mm256_and_ps(_mm256_set1_ps(v), _mm256_load_ps(MASK.0.get_unchecked(at).as_ptr().cast()))
        };
        let far =
            |x: __m256, wave: usize| _mm256_xor_ps(x, _mm256_load_ps(MASK.1.get_unchecked(wave & 1).as_ptr().cast()));
        let x = one(v * scales.column[k], column);
        self.upper = _mm256_add_ps(self.upper, x);
        self.lower = _mm256_add_ps(self.lower, far(x, row));
        let x = one(v * scales.row[k], row);
        self.left = _mm256_add_ps(self.left, x);
        self.right = _mm256_add_ps(self.right, far(x, column));
    }
}
/// Coarse, medium, fine.
static ZONE: [u8; 64] = {
    let mut t = [3; 64];
    let mut k = 0;
    while k < 28 {
        t[k] = if k < 6 { 0 } else { 1 + (k > 14) as u8 };
        k += 1;
    }
    t
};

// Sizes of numbers: small ones as they are, larger ones as a class with some more bits.
static BASE: [u16; 16] = [0, 1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 129, 257];
static BITS: [u8; 16] = [0, 0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 6, 7, 11];
/// What stands for the class where it only serves to foretell others.
static SIZE: [u8; 16] = [0, 1, 2, 3, 4, 5, 7, 10, 14, 20, 28, 40, 56, 90, 180, 255];
static CLASS: [u8; 258] = {
    let mut t = [0; 258];
    let (mut size, mut c) = (0, 0);
    while size < 258 {
        while c < 15 && size >= BASE[c + 1] as usize {
            c += 1;
        }
        t[size] = c as u8;
        size += 1;
    }
    t
};
#[inline(always)]
fn class_of(size: u32) -> u32 {
    CLASS[size.min(257) as usize].into()
}

/// Classes of the number of the last coefficient, the first of each.
static LAST: [u8; 17] = [0, 1, 2, 3, 4, 5, 6, 7, 9, 12, 16, 21, 27, 35, 45, 55, 64];
static LAST_CLASS: [u8; 64] = {
    let mut t = [0; 64];
    let (mut k, mut c) = (0, 0);
    while k < 64 {
        while k >= LAST[c + 1] as usize {
            c += 1;
        }
        t[k] = c as u8;
        k += 1;
    }
    t
};

/// Fifteen levels of sums, the same for many at once.
#[repr(C, align(16))]
struct Levels([u8; 16], [u8; 16]);
static OF_SUM: Levels = Levels(
    [0, 1, 2, 3, 4, 5, 5, 6, 6, 7, 7, 7, 7, 8, 8, 8],
    [0, 9, 10, 11, 11, 12, 12, 12, 13, 13, 13, 13, 13, 13, 13, 14],
);
static OF_GUESS: Levels = Levels(
    [0, 1, 2, 3, 4, 4, 5, 5, 6, 6, 6, 7, 7, 7, 7, 8],
    [0, 9, 10, 11, 11, 12, 12, 12, 13, 13, 13, 13, 13, 13, 13, 14],
);
impl Levels {
    #[inline(always)]
    unsafe fn of(&self, x: __m256i) -> __m256i {
        let table = |t: &[u8; 16]| _mm256_broadcastsi128_si256(_mm_load_si128(t.as_ptr().cast()));
        let low = _mm256_shuffle_epi8(table(&self.0), _mm256_min_epu8(x, _mm256_set1_epi8(15)));
        let high = _mm256_and_si256(_mm256_srli_epi16::<4>(x), _mm256_set1_epi8(15));
        _mm256_max_epu8(low, _mm256_shuffle_epi8(table(&self.1), high))
    }
    const fn table(&self) -> [u8; 256] {
        let mut t = [0; 256];
        let mut i = 0;
        while i < 256 {
            t[i] = if i < 16 { self.0[i] } else { self.1[i / 16] };
            i += 1;
        }
        t
    }
}
static LEVEL_OF_SUM: [u8; 256] = OF_SUM.table();

/// The value at a border of every wave that a coefficient stands for, with the factor that belongs to the mean.
const AT_BORDER: [f32; 8] =
    [0.707_106_77, 0.980_785_25, 0.923_879_5, 0.831_469_6, 0.707_106_77, 0.555_570_24, 0.382_683_43, 0.195_090_32];

/// What a component's rounding makes of all that.
#[repr(C, align(32))]
pub struct Scales {
    /// From the sums back to coefficients: the first row, then the first column.
    back: [f32; 16],
    /// What each coefficient adds to the sum of its column and of its row.
    column: [f32; 64],
    row: [f32; 64],
    /// How much those before an inner coefficient say about it, in 1/16.
    weight: [[u16; 6]; 64],
}
impl Scales {
    pub fn new(steps: &Steps) -> Self {
        let mut s = Self { back: [0.0; 16], column: [0.0; 64], row: [0.0; 64], weight: [[0; 6]; 64] };
        for k in 0..64 {
            let (v, u) = (usize::from(ORDER[k] / 8), usize::from(ORDER[k] % 8));
            let step = f32::from(steps[k]);
            s.column[k] = step * AT_BORDER[v];
            s.row[k] = step * AT_BORDER[u];
            if v == 0 {
                s.back[u] = 1.0 / (step * AT_BORDER[0]);
            }
            if u == 0 {
                s.back[8 + v] = 1.0 / (step * AT_BORDER[0]);
            }
            const PARTS: [u32; 6] = [16, 16, 8, 8, 8, 16];
            for i in 0..6 {
                if BEFORE[k][i] != NONE {
                    let other = u32::from(steps[usize::from(BEFORE[k][i])]);
                    let own = u32::from(steps[k]);
                    s.weight[k][i] = ((PARTS[i] * other + own / 2) / own).min(255) as u16;
                }
            }
        }
        s
    }
}

/// What a block leaves behind for those around it. The first line of the cache has all that it takes for most of them: large pictures
/// have thousands in a row, and they share the cache with the models.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Near {
    /// Of the first 32 coefficients, 255 at most.
    coarse: [u8; 32],
    /// The sums of its columns at the lower border, times `FINER`.
    below: [i16; 8],
    pub dc: i16,
    /// Of the block to the left of it, and of the one above.
    pub dc_left: i16,
    pub dc_above: i16,
    /// How far off the guess for the mean was.
    error: u16,
    /// Class of the number of the last coefficient.
    pub last: u8,
    /// Whether there is anything in the second line.
    is_fine: bool,
    pad: [u8; 6],
    /// Of the other 32.
    fine: [u8; 32],
    rest: [u8; 32],
}
unsafe impl crate::base::Plain for Near {}
const FINER: f32 = 4.0;
impl Near {
    pub const NOTHING: Self = Self {
        coarse: [0; 32],
        below: [0; 8],
        dc: 0,
        dc_left: 0,
        dc_above: 0,
        error: 0,
        last: 0,
        is_fine: false,
        pad: [0; 6],
        fine: [0; 32],
        rest: [0; 32],
    };
    /// Where the size of a coefficient lies, from the first one on.
    #[inline(always)]
    const fn at(k: usize) -> usize {
        const { assert!(core::mem::offset_of!(Near, fine) == 64) };
        k + (k & 32)
    }
    #[inline(always)]
    unsafe fn sizes(&self, half: usize) -> __m256i {
        if half == 0 {
            load(self.coarse.as_ptr())
        } else if self.is_fine {
            load(self.fine.as_ptr())
        } else {
            _mm256_setzero_si256()
        }
    }
    #[inline(always)]
    unsafe fn below(&self) -> __m256 {
        let sums = _mm256_cvtepi32_ps(_mm256_cvtepi16_epi32(load(self.below.as_ptr().cast())));
        _mm256_mul_ps(sums, _mm256_set1_ps(1.0 / FINER))
    }
    /// Copies as much as there is.
    #[inline(always)]
    pub unsafe fn copy_to(&self, to: *mut Self) {
        let (from, to) = (core::ptr::from_ref(self).cast::<u8>(), to.cast::<u8>());
        for i in 0..if self.is_fine { 4 } else { 2 } {
            store::<__m256i>(to.add(32 * i), load(from.add(32 * i)));
        }
    }
}
/// And for the one to its right.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Beside {
    sums: [f32; 8],
}
impl Beside {
    pub const NOTHING: Self = Self { sums: [0.0; 8] };
}

/// Sets of models: for the first component and for all others, both once more for the last coefficient, which is not zero.
const SETS: usize = 4;
const LEVELS: usize = 16;
#[repr(C)]
struct OurModels {
    last: [Cdf16; 2048],
    last_more: [Cdf16; 2 * 16],
    /// Mean: by the errors nearby, and by the two next to it.
    dc: [Cdf16; 2 * 64],
    dc_pair: [Cdf16; 2 * 64],
    escape: [Cdf16; 2],
    last_sum: [Cdf16; 2 * 64],
    last_other: [Cdf16; 2 * 1024],
    /// Edges, by their guess and by the same coefficient of blocks around.
    edge: [Cdf16; SETS * EDGE_COUNT * LEVELS * LEVELS],
    /// All others, by those before them and by the blocks around.
    inner: [Cdf16; SETS * 4 * LEVELS * LEVELS],
    // Both, by number and level around, by number and how many are left, by number and level before or that of the guess.
    around: [Cdf16; SETS * 64 * LEVELS],
    left: [Cdf16; SETS * 64 * LEVELS],
    before: [Cdf16; SETS * 64 * LEVELS],
}
unsafe impl Models for OurModels {}

/// Probability in 1/32768 that a guess for a sign is right.
type Flag = u16;
const FLAGS: usize = 2 * LEVELS * 8;

struct Mixing {
    number: [Weights<4>; SETS * 64],
    last: [Weights<3>; 2],
    dc: [Weights<2>; 2 * 16],
}

/// The filter that guesses the mean of a block.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
struct Filter {
    weight: [f32; 8],
    /// Running average of its errors, times 16.
    average: u32,
}
impl Filter {
    /// Half way between what the blocks to the left and above say.
    const NEW: Self = Self { weight: [0.5, 0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0], average: 0 };
}
/// Which models a number has.
#[derive(Clone, Copy)]
struct Place {
    set: usize,
    k: usize,
    // levels
    around: usize,
    before: usize,
    left: usize,
}

/// Everything that adapts.
#[derive(Default)]
pub struct Memory {
    models: Buffer<Cdf16>,
    mixing: Option<Box<Mixing>>,
}

/// The two directions. A cursor is a copy of what the coder has, so that it can stay in registers while a block is coded.
pub trait Cursor: Copy {
    const DECODES: bool;
    /// Codes a symbol and returns it. The states take turns.
    unsafe fn symbol(&mut self, dist: __m256i, s: u32) -> u32;
    /// At most 15 bits.
    unsafe fn bits(&mut self, v: u32, n: u32) -> u32;
    /// `p`: of 0, in 1/32768.
    unsafe fn flag(&mut self, p: u32, s: u32) -> u32;
    /// False when there was not as much input as has been used. What comes then is of no use, but does no harm.
    fn is_good(&self) -> bool;
}
#[derive(Clone, Copy)]
pub struct Giving {
    pub sink: Collector<4>,
    turn: usize,
}
impl Giving {
    pub fn new(sink: Collector<4>) -> Self {
        Self { sink, turn: 0 }
    }
    #[inline(always)]
    fn next(&mut self) -> usize {
        let t = self.turn;
        self.turn = (t + 1) & 3;
        t
    }
}
impl Cursor for Giving {
    const DECODES: bool = false;
    #[inline(always)]
    unsafe fn symbol(&mut self, dist: __m256i, s: u32) -> u32 {
        let t = self.next();
        self.sink.put_in(t, dist, s);
        s
    }
    #[inline(always)]
    unsafe fn bits(&mut self, v: u32, n: u32) -> u32 {
        let t = self.next();
        self.sink.bits_in(t, v, n);
        v
    }
    #[inline(always)]
    unsafe fn flag(&mut self, p: u32, s: u32) -> u32 {
        let t = self.next();
        self.sink.flag_in(t, p, s);
        s
    }
    #[inline(always)]
    fn is_good(&self) -> bool {
        true
    }
}
#[derive(Clone, Copy)]
pub struct Taking {
    pub source: RansReader<4>,
    /// So many symbols have come.
    pub count: u32,
}
impl Taking {
    #[inline(always)]
    fn next(&mut self) {
        self.source.stay_near();
        self.source.turn();
        self.count = self.count.wrapping_add(1);
    }
}
impl Cursor for Taking {
    const DECODES: bool = true;
    #[inline(always)]
    unsafe fn symbol(&mut self, dist: __m256i, _: u32) -> u32 {
        let s = self.source.decode_in(0, dist);
        self.next();
        s
    }
    #[inline(always)]
    unsafe fn bits(&mut self, _: u32, n: u32) -> u32 {
        let v = self.source.bits_in(0, n);
        self.next();
        v
    }
    #[inline(always)]
    unsafe fn flag(&mut self, p: u32, _: u32) -> u32 {
        let s = self.source.flag_in(0, p);
        self.next();
        s
    }
    #[inline(always)]
    fn is_good(&self) -> bool {
        !self.source.overrun()
    }
}

/// What surrounds a block. All of them are there, with nothing in them where there is no block.
pub struct Around<'a> {
    pub left: &'a Near,
    pub above: &'a Near,
    pub above_left: &'a Near,
    pub above_right: &'a Near,
    pub beside: &'a Beside,
    pub has_left: bool,
    pub has_above: bool,
    pub has_above_right: bool,
    /// The block of the component before that lies in the same place, if there is one.
    pub other: &'a Near,
    /// Class of the last coefficient of the first component there.
    pub first_last: u32,
    /// 0 for the first component, 1 for the second, 2 for the others.
    pub component: usize,
}

const STEP: f32 = 0.02;
/// How many bits of an error of the mean are noise, by how large it is expected to be.
static NOISE: [u8; 64] = {
    let mut t = [0; 64];
    let mut l = 0;
    while l < 64 {
        // the smallest x with this level, in 1/160 of an error
        let x = ((4 + l as u64 % 4) * (1 << (l / 4))) as f64 / 160.0;
        let mut k = 0;
        while k < 10 && ((2u32 << k) as f64) < x * 0.7 {
            k += 1;
        }
        t[l] = k as u8;
        l += 1;
    }
    t
};
/// 4 * log2(x), roughly.
#[inline(always)]
fn level(x: u32) -> usize {
    let v = x | 4;
    let top = log2_floor(v);
    (((top - 2) * 4 + (v >> (top - 2) & 3)) as usize).min(63)
}

#[inline(always)]
unsafe fn sum(a: __m256) -> f32 {
    let x = _mm_add_ps(_mm256_castps256_ps128(a), _mm256_extractf128_ps::<1>(a));
    let y = _mm_add_ps(x, _mm_movehl_ps(x, x));
    _mm_cvtss_f32(_mm_add_ss(y, _mm_shuffle_ps::<1>(y, y)))
}

/// Everything that adapts to the pictures of a block.
pub struct Coder<'a> {
    m: &'a mut OurModels,
    w: &'a mut Mixing,
    flags: [Flag; FLAGS],
    filters: [Filter; 4],
    /// Weights learn now and then.
    turn: u32,
}
impl<'a> Coder<'a> {
    pub fn new(memory: &'a mut Memory) -> Self {
        memory.models.resize(OurModels::COUNT);
        let m = unsafe { &mut *memory.models.mut_ptr().cast::<OurModels>() };
        m.reset();
        let fresh = || {
            let (number, last, dc) = ([Weights::new(); SETS * 64], [Weights::new(); 2], [Weights::new(); 2 * 16]);
            Mixing { number, last, dc }
        };
        let w = memory.mixing.get_or_insert_with(|| Box::new(fresh()));
        **w = fresh();
        Self { m, w, flags: [1 << 14; FLAGS], filters: [Filter::NEW; 4], turn: 0 }
    }
    /// Another picture, or another part of it.
    pub fn next_part(&mut self) {
        self.filters = [Filter::NEW; 4];
    }

    /// Codes the class of a number. `own`: the model that knows most about it.
    #[inline(always)]
    unsafe fn number<C: Cursor>(&mut self, io: &mut C, own: *mut Cdf16, x: Place, s: u32) -> u32 {
        let at = x.set * 64 * LEVELS + x.k * LEVELS;
        let around: *mut Cdf16 = self.m.around.as_mut_ptr().add(at + x.around);
        let before: *mut Cdf16 = self.m.before.as_mut_ptr().add(at + x.before);
        let left: *mut Cdf16 = self.m.left.as_mut_ptr().add(at + x.left);
        let all: [*const Cdf16; 4] = [own, around, before, left];
        let w = self.w.number.get_unchecked_mut(x.set * 64 + x.k);
        let s = io.symbol(mix(all, w), s);
        self.turn = self.turn.wrapping_add(1);
        if unlikely(self.turn & 7 == 0) {
            w.learn::<5>(all, s);
        }
        for m in [own, around, before, left] {
            adapt_warm::<6>(&mut *m, s);
        }
        s
    }

    /// One block. `b` has everything in it when it is coded, and nothing when it is to be decoded. False when that is damaged.
    #[inline(always)]
    pub unsafe fn block<C: Cursor>(
        &mut self, cursor: &mut C, scales: &Scales, near: &mut Near, beside: &mut Beside, x: &Around, b: &mut Block,
    ) -> bool {
        let mut io = *cursor;
        let class = usize::from(x.component != 0);
        let mut good = true;

        // ---- the last one
        let known = 63 - (b.there | 1).leading_zeros();
        let [l, a, al, ar] = [x.left, x.above, x.above_left, x.above_right].map(|n| u32::from(n.last));
        let i = if class == 0 {
            (l * 64 + a * 4 + (al.max(ar) + 2) / 5) as usize
        } else {
            let few = |x: u32| x.div_ceil(2).min(3);
            1024 + ((x.component as u32 - 1) * 512
                + x.first_last * 32
                + few(l) * 8
                + few(a) * 2
                + u32::from(if x.component == 1 { al + ar != 0 } else { x.other.last != 0 }))
                as usize
        };
        let own: *mut Cdf16 = self.m.last.as_mut_ptr().add(i & 2047);
        let known_class = u32::from(LAST_CLASS[known as usize & 63]);
        let all: *mut Cdf16 = self.m.last_sum.as_mut_ptr().add(class * 64 + (l + a + al + ar) as usize);
        let o = if x.component == 2 { u32::from(x.other.last) } else { l };
        let other: *mut Cdf16 =
            self.m.last_other.as_mut_ptr().add(class * 1024 + ((x.first_last * 16 + o) as usize & 1023));
        let three: [*const Cdf16; 3] = [own, all, other];
        let c = io.symbol(mix(three, &self.w.last[class]), known_class);
        if self.turn & 1 == 0 {
            self.w.last[class].learn::<5>(three, c);
        }
        for m in [own, all, other] {
            adapt_warm::<6>(&mut *m, c);
        }
        let first = u32::from(LAST[c as usize & 15]);
        let mut last = first;
        if c >= 7 {
            let m = &mut self.m.last_more[(class * 16 + c as usize) & 31];
            let s = io.symbol(alone(m), known.wrapping_sub(first) & 15);
            adapt_warm::<6>(m, s);
            last = (first + s).min(63);
        }

        // written one by one where they belong: whoever reads them as a whole comes much later
        let sizes: *mut u8 = core::ptr::from_mut(near).cast();
        store(sizes, _mm256_setzero_si256());
        near.is_fine = last > 31;
        if near.is_fine {
            store(near.fine.as_mut_ptr(), _mm256_setzero_si256());
        }
        let mut sums = Sums::new();
        let mut there = 0u64;
        if last != 0 {
            #[repr(C, align(32))]
            struct Bytes([u8; 64]);
            let mut classes = [0u8; 64];
            // ---- how large the same coefficient is in the blocks around
            let mut around = Bytes([0; 64]);
            for half in 0..1 + usize::from(last > 31) {
                let of = |n: &Near| n.sizes(half);
                let next = _mm256_adds_epu8(of(x.left), of(x.above));
                let mut all = _mm256_adds_epu8(
                    _mm256_adds_epu8(next, next),
                    _mm256_adds_epu8(of(x.above_left), of(x.above_right)),
                );
                if x.component == 2 {
                    let other = of(x.other);
                    all = _mm256_adds_epu8(all, _mm256_adds_epu8(other, other));
                }
                store(around.0.as_mut_ptr().add(32 * half), OF_SUM.of(all));
            }
            let left_level = |k: usize| usize::from(LEVEL_OF_SUM[last as usize - k]);
            // ---- the inner ones
            let count = usize::from(INNER.1[last as usize & 63]);
            for i in 0..count {
                let k = usize::from(*INNER.0.get_unchecked(i)) & 63;
                let before = |i: usize| u32::from(*sizes.add(Near::at(usize::from(BEFORE[k][i]) & 63)));
                let part = |i: usize| before(i) * u32::from(scales.weight[k][i]);
                let e = (part(0) + part(1) + part(2) + part(3) + part(4) + part(5) + 8) >> 4;
                let q2 = usize::from(LEVEL_OF_SUM[e.min(255) as usize]);
                let q1 = usize::from(*around.0.get_unchecked(k));
                let set = class * 2 + usize::from(k == last as usize);
                let at = (set * 4 + usize::from(ZONE[k])) * 256 + q2 * 16 + q1;
                let own = self.m.inner.as_mut_ptr().add(at);
                let v = if C::DECODES { 0 } else { class_of(u32::from(b.at[k].unsigned_abs())) };
                let s = self.number(&mut io, own, Place { set, k, around: q1, before: q2, left: left_level(k) }, v);
                *sizes.add(Near::at(k)) = SIZE[s as usize & 15];
                classes[k] = s as u8;
                there |= u64::from(s != 0) << k;
                if unlikely(i & 7 == 7 && !io.is_good()) {
                    good = false;
                    break;
                }
            }
            // their signs, then the rest of large ones
            let mut left = there;
            let mut count = there.count_ones();
            let mut signs = 0u64;
            if !C::DECODES {
                let mut all = there;
                let mut i = 0;
                while all != 0 {
                    signs |= u64::from(b.at[all.trailing_zeros() as usize & 63] < 0) << i;
                    all &= all - 1;
                    i += 1;
                }
            }
            let mut done = 0;
            while count != 0 {
                let n = count.min(15);
                signs |= u64::from(io.bits((signs >> done) as u32 & ((1 << n) - 1), n)) << done;
                (done, count) = (done + n, count - n);
            }
            while left != 0 {
                let k = left.trailing_zeros() as usize & 63;
                left &= left - 1;
                let v = Self::rest(&mut io, usize::from(classes[k]), b.at[k]);
                let v = if signs & 1 != 0 { -v } else { v };
                signs >>= 1;
                b.at[k] = v as i16;
                sums.add(scales, k, v as f32);
            }
            good &= io.is_good();

            // ---- the edges
            let count = usize::from(EDGES.1[last as usize & 63]);
            if count != 0 {
                let side = |there: bool, other: __m256, own: __m256, back: usize| {
                    let off = _mm256_sub_ps(other, own);
                    let guess = _mm256_mul_ps(off, _mm256_load_ps(scales.back.as_ptr().add(back)));
                    _mm256_and_ps(guess, _mm256_castsi256_ps(_mm256_set1_epi32(-i32::from(there))))
                };
                let beside = _mm256_load_ps(x.beside.sums.as_ptr());
                let guess = [side(x.has_above, x.above.below(), sums.upper, 0), side(x.has_left, beside, sums.left, 8)];
                let negative = (_mm256_movemask_ps(guess[0]) | _mm256_movemask_ps(guess[1]) << 8) as u32;
                // four times as large, without the sign
                let large = |g| {
                    let size = _mm256_andnot_ps(_mm256_set1_ps(-0.0), g);
                    _mm256_cvttps_epi32(_mm256_min_ps(_mm256_mul_ps(size, _mm256_set1_ps(4.0)), _mm256_set1_ps(255.0)))
                };
                let words =
                    _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packus_epi32(large(guess[0]), large(guess[1])));
                let bytes = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packus_epi16(words, words));
                let mut levels = Bytes([0; 64]);
                store(levels.0.as_mut_ptr(), OF_GUESS.of(bytes));
                let mut edges = 0u32;
                for i in 0..count {
                    let k = usize::from(EDGES.0[i & 15]) & 63;
                    let g = usize::from(levels.0[usize::from(GUESS_AT[i]) & 15]);
                    let q1 = usize::from(*around.0.get_unchecked(k));
                    let set = class * 2 + usize::from(k == last as usize);
                    let own = self.m.edge.as_mut_ptr().add(((set * EDGE_COUNT + i) * 16 + g) * 16 + q1);
                    let v = if C::DECODES { 0 } else { class_of(u32::from(b.at[k].unsigned_abs())) };
                    let s = self.number(&mut io, own, Place { set, k, around: q1, before: g, left: left_level(k) }, v);
                    *sizes.add(Near::at(k)) = SIZE[s as usize & 15];
                    classes[k] = s as u8;
                    edges |= u32::from(s != 0) << i;
                    there |= u64::from(s != 0) << k;
                }
                good &= io.is_good();
                while edges != 0 {
                    let i = edges.trailing_zeros() as usize & 15;
                    edges &= edges - 1;
                    let k = usize::from(EDGES.0[i]) & 63;
                    let at = usize::from(GUESS_AT[i]) & 15;
                    let guess = negative >> at & 1;
                    let flag = &mut self.flags
                        [((class * 16 + usize::from(levels.0[at])) * 8 + usize::from(classes[k].min(4))) & (FLAGS - 1)];
                    let p = u32::from(*flag);
                    let wrong = io.flag(p, u32::from(b.at[k] < 0) ^ guess);
                    *flag = if wrong == 0 { p + ((32704 - p) >> 6) } else { p - ((p - 64) >> 6) } as Flag;
                    let v = Self::rest(&mut io, usize::from(classes[k]), b.at[k]);
                    let v = if wrong ^ guess != 0 { -v } else { v };
                    b.at[k] = v as i16;
                    sums.add(scales, k, v as f32);
                }
            }
            good &= io.is_good();
        }
        b.there = there;

        // ---- the mean
        let filter = &mut self.filters[x.component & 3];
        let mean = |dc: i16| f32::from(dc);
        let base = mean(if x.has_left { x.left.dc } else { x.above.dc });
        let above = if x.has_above { mean(x.above.dc) } else { base };
        let from_above = (f32::from(x.above.below[0]) / FINER - _mm256_cvtss_f32(sums.upper)) * scales.back[0];
        let from_left = (x.beside.sums[0] - _mm256_cvtss_f32(sums.left)) * scales.back[0];
        let either = |has: bool, a: f32, b: f32| if has { a } else { b };
        let left_or = either(x.has_left, from_left, from_above);
        let inputs = _mm256_setr_ps(
            left_or,
            either(x.has_above, from_above, left_or),
            above,
            either(x.has_above && x.has_left, mean(x.above_left.dc), base),
            either(x.has_above_right, mean(x.above_right.dc), above),
            either(x.has_left, mean(x.left.dc_left), base),
            either(x.has_above, mean(x.above.dc_above), above),
            base + mean(x.other.dc) - mean(x.other.dc_left),
        );
        let known = x.has_left || x.has_above;
        let inputs = _mm256_and_ps(
            _mm256_sub_ps(inputs, _mm256_set1_ps(base)),
            _mm256_castsi256_ps(_mm256_set1_epi32(-i32::from(known))),
        );
        let weight: __m256 = _mm256_load_ps(filter.weight.as_ptr());
        let most = MOST_DC as f32;
        let guess = base + sum(_mm256_mul_ps(inputs, weight));
        let guess = _mm_cvtss_f32(_mm_min_ss(_mm_max_ss(_mm_set_ss(guess), _mm_set_ss(-most)), _mm_set_ss(most)));
        let step = STEP / (4.0 + sum(_mm256_mul_ps(inputs, inputs)));
        let predicted = _mm_cvtss_si32(_mm_set_ss(guess));

        let [left, up, right] = [x.left, x.above, x.above_right].map(|n| u32::from(n.error));
        let expected = (2 * left + 2 * up + right) * 16 + filter.average * 5;
        let by = level(expected);
        let noise = u32::from(NOISE[by]);
        let off = i32::from(b.at[0]) - predicted;
        let q = off >> noise;
        let own: *mut Cdf16 = &raw mut self.m.dc[class * 64 + by];
        let pair: *mut Cdf16 = &raw mut self.m.dc_pair[class * 64 + (left.min(7) * 8 + up.min(7)) as usize];
        let known = (q + 8).clamp(0, 15) as u32;
        let two: [*const Cdf16; 2] = [own, pair];
        let w = &mut self.w.dc[class * 16 + by / 4];
        let s = io.symbol(mix(two, w), known);
        if self.turn & 1 == 0 {
            w.learn::<5>(two, s);
        }
        adapt_warm::<6>(&mut *pair, s);
        adapt_warm::<6>(&mut *own, s);
        let mut q = s as i32 - 8;
        if unlikely(s == 0 || s == 15) {
            let real = (i32::from(b.at[0]) - predicted) >> noise;
            let more = (if s != 0 { real.wrapping_sub(7) } else { (-8i32).wrapping_sub(real) }).wrapping_add(1) as u32;
            let m = &mut self.m.escape[(s & 1) as usize];
            let n = io.symbol(alone(m), log2_floor(more).min(15));
            adapt_warm::<5>(m, n);
            let more = (1 << n | io.bits(more & ((1 << n) - 1), n)) as i32 - 1;
            q = if s != 0 { 7 + more } else { -8 - more };
        }
        let off = if noise != 0 { q << noise | io.bits(off as u32 & ((1 << noise) - 1), noise) as i32 } else { q };
        let dc = predicted + off;
        if unlikely(dc.abs() > MOST_DC) {
            good = false;
        }
        let dc = dc.clamp(-MOST_DC, MOST_DC);
        b.at[0] = dc as i16;
        let error = dc as f32 - guess;
        let gain = _mm256_set1_ps(error * step);
        _mm256_store_ps(filter.weight.as_mut_ptr(), _mm256_add_ps(weight, _mm256_mul_ps(gain, inputs)));
        let size = off.unsigned_abs().min((1 << 16) - 1);
        filter.average = filter.average + size - (filter.average >> 4);

        // ---- for others
        sums.add(scales, 0, dc as f32);
        let lower = _mm256_cvtps_epi32(_mm256_mul_ps(sums.lower, _mm256_set1_ps(FINER)));
        let lower = _mm_packs_epi32(_mm256_castsi256_si128(lower), _mm256_extracti128_si256::<1>(lower));
        store(near.below.as_mut_ptr().cast(), lower);
        _mm256_store_ps(beside.sums.as_mut_ptr(), sums.right);
        near.dc = dc as i16;
        near.dc_left = if x.has_left { x.left.dc } else { dc as i16 };
        near.dc_above = if x.has_above { x.above.dc } else { dc as i16 };
        near.error = size as u16;
        near.last = LAST_CLASS[last as usize & 63];
        *cursor = io;
        good
    }
    /// The size of a number of a class.
    #[inline(always)]
    unsafe fn rest<C: Cursor>(io: &mut C, class: usize, v: i16) -> i32 {
        let class = class & 15;
        let base = u32::from(BASE[class]);
        let n = u32::from(BITS[class]);
        let mut size = base;
        if unlikely(n != 0) {
            size += io.bits(u32::from(v.unsigned_abs()).wrapping_sub(base) & ((1 << n) - 1), n);
        }
        size as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes() {
        for size in 0..=2047u32 {
            let c = class_of(size) as usize;
            let (base, n) = (u32::from(BASE[c]), u32::from(BITS[c]));
            assert!((base..base + (1 << n)).contains(&size), "{size} is not in class {c}");
        }
        for k in 0..64 {
            let c = usize::from(LAST_CLASS[k]);
            assert!((LAST[c]..LAST[c + 1]).contains(&(k as u8)) && LAST[c + 1] - LAST[c] <= 16);
        }
    }
    #[test]
    fn every_coefficient_has_its_place() {
        let mut all: Vec<u8> = INNER.0.iter().chain(&EDGES.0).copied().collect();
        all.sort();
        assert!(all.iter().copied().eq(1..64));
        for (i, k) in EDGES.0.iter().enumerate() {
            let n = ORDER[usize::from(*k)];
            assert_eq!(GUESS_AT[i], if n < 8 { n } else { 8 + n / 8 });
        }
        for &k in &INNER.0 {
            for &b in &BEFORE[usize::from(k)] {
                assert!(b == NONE || (b < k && is_inner(b.into())), "{b} before {k}");
            }
        }
    }
}
