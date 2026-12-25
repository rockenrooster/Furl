//! Finds out how unknown data stores its samples.
use core::arch::x86_64::*;

use super::wide::{Wide, settle};
use super::{MAX_ROW, MIN_ROW, Shape};
use crate::base::load;

const WINDOW: usize = 1024; // bytes looked at in one place
const PLACES: usize = 6;
/// Bits a value takes when errors spread like exp(-|x|), beyond log2 of their mean.
const LAPLACE: f32 = 2.44;

#[inline(always)]
unsafe fn sum_u32(v: __m256i) -> u64 {
    core::mem::transmute::<__m256i, [u32; 8]>(v).iter().map(|x| u64::from(*x)).sum()
}
#[inline(always)]
unsafe fn swap(v: __m256i) -> __m256i {
    _mm256_shuffle_epi8(
        v,
        _mm256_setr_epi8(
            1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14, 1, 0, 3, 2, 5, 4, 7, 6, 9, 8, 11, 10, 13, 12, 15, 14,
        ),
    )
}
/// Sizes of the differences between two vectors of samples, added up in eight parts. `BENDS`: how much they differ from the differences before, in
/// samples of two bytes.
#[inline(always)]
unsafe fn differences<const WIDE: bool, const BIG: bool, const BENDS: bool>(p: *const u8, back: usize) -> __m256i {
    let (mut a, mut b): (__m256i, __m256i) = (load(p), load(p.sub(back)));
    if !WIDE {
        return _mm256_sad_epu8(_mm256_abs_epi8(_mm256_sub_epi8(a, b)), _mm256_setzero_si256());
    }
    if BIG {
        a = swap(a);
        b = swap(b);
    }
    let mut d = _mm256_sub_epi16(a, b);
    if BENDS {
        let c: __m256i = load(p.sub(2 * back));
        d = _mm256_sub_epi16(d, _mm256_sub_epi16(b, if BIG { swap(c) } else { c }));
    }
    let d = _mm256_abs_epi16(d);
    _mm256_add_epi32(_mm256_and_si256(d, _mm256_set1_epi32(0xffff)), _mm256_srli_epi32::<16>(d))
}

/// Estimated bits per byte when every sample is predicted by the one `back` bytes before it. Differences wrap around,
/// so signs do not matter. Averages over short stretches, because the coder adapts to them as well.
unsafe fn cost<const WIDE: bool, const BIG: bool, const BENDS: bool>(p: *const u8, back: usize) -> f32 {
    const STRETCH: usize = 64;
    let width = if WIDE { 2.0 } else { 1.0 };
    let mut bits = 0.0f32;
    for at in (0..WINDOW).step_by(STRETCH) {
        let sum: u64 =
            (at..at + STRETCH).step_by(32).map(|i| sum_u32(differences::<WIDE, BIG, BENDS>(p.add(i), back))).sum();
        bits += (sum as f32 * width / STRETCH as f32 + 0.35).log2() + LAPLACE;
    }
    bits.max(0.0) / (WINDOW as f32 / STRETCH as f32) / width
}

/// The same for samples of three and four bytes in all places, for the usual numbers of channels. `values`: of each place the numbers, one after
/// the other, and how many bits below them nobody can foretell.
fn cost_of_wide(values: &[(Vec<i32>, f32)], channels: usize) -> f32 {
    const STRETCH: usize = 16;
    let (mut bits, mut parts) = ([0.0f32; 2], 0);
    for (v, rest) in values {
        let at = |k: usize| v[k * channels..].chunks_exact(STRETCH);
        for ((a, b), c) in at(2).zip(at(1)).zip(at(0)) {
            let (mut plain, mut bends) = (0, 0);
            for ((a, b), c) in a.iter().zip(b).zip(c) {
                let d = a.wrapping_sub(*b);
                plain += u64::from(d.unsigned_abs());
                bends += u64::from(d.wrapping_sub(b.wrapping_sub(*c)).unsigned_abs());
            }
            for (bits, sum) in bits.iter_mut().zip([plain, bends]) {
                *bits += (sum as f32 / STRETCH as f32 + 0.35).log2() + LAPLACE + rest;
            }
            parts += 1;
        }
    }
    bits[0].min(bits[1]).max(0.0) / parts.max(1) as f32
}
/// What samples of three and four bytes these could be, from a look at the highest byte: it differs much less from that of the sample before than a
/// lower one does. For floats it has the sign and part of the exponent. This rules out nearly everything that other data could be
/// taken for, in a few microseconds.
fn wide_kinds(data: &[u8], places: &[usize]) -> Vec<Shape> {
    // a whole number of vectors and of samples of both sizes
    const PART: usize = 960;
    const { assert!(PART <= WINDOW && PART.is_multiple_of(96)) };
    let mut out = Vec::new();
    for width in [3usize, 4] {
        // the bytes of a vector that have some place in their samples: the pattern repeats after one or three vectors
        let mask = |vector: usize, place: usize| -> __m256i {
            let of_place: [u8; 32] = core::array::from_fn(|i| if (32 * vector + i) % width == place { 255 } else { 0 });
            unsafe { load(of_place.as_ptr()) }
        };
        let masks: [[__m256i; 4]; 3] = core::array::from_fn(|v| core::array::from_fn(|place| mask(v, place)));
        let count = (places.len() * PART / width) as u64;
        let mut steady = [false; 4];
        for channels in [1, 2, 4, 6, 8] {
            let mut sums = [unsafe { _mm256_setzero_si256() }; 4];
            for at in places {
                let at = at / width * width;
                for k in 0..PART / 32 {
                    unsafe {
                        let p = data.as_ptr().add(at + 32 * k);
                        let d = _mm256_abs_epi8(_mm256_sub_epi8(load(p), load(p.sub(width * channels))));
                        for (sum, mask) in sums.iter_mut().zip(masks[k % 3]).take(width) {
                            let own = _mm256_sad_epu8(_mm256_and_si256(d, mask), _mm256_setzero_si256());
                            *sum = _mm256_add_epi64(*sum, own);
                        }
                    }
                }
            }
            let sums = sums.map(|v| unsafe { sum_u32(v) });
            // at least twice as much below, and a difference of two on average
            let most = sums.into_iter().max().unwrap_or(0);
            if most > 2 * count {
                steady = core::array::from_fn(|place| steady[place] || sums[place] * 2 < most);
            }
        }
        // exponents of floats from 2^-39 up to 2^16; many can be zero
        let (mut exponents, mut zeros) = ([0; 4], [0; 4]);
        if width == 4 {
            for x in places.iter().flat_map(|at| data[at & !3..][..PART].as_chunks::<4>().0) {
                for (place, b) in x.iter().enumerate() {
                    exponents[place] += u64::from((0x2c..=0x47).contains(&(b & 0x7f)));
                    zeros[place] += u64::from(b & 0x7f == 0);
                }
            }
        }
        for place in 0..width {
            // the highest byte is the last or the first one
            let mut add = |big: bool, float: bool| {
                let skip = if big { place } else { (place + 1) % width } as u32;
                out.push(Shape { width: width as u8, big, float, negative: true, skip, ..Default::default() });
            };
            if steady[place] {
                add(false, false);
                add(true, false);
            }
            let others = count - zeros[place];
            if others * 8 > count && exponents[place] * 8 > others * 7 {
                add(false, true);
                add(true, true);
            }
        }
    }
    out
}
/// Calls offer(bits per byte, shape) for everything that these could be.
fn try_wide(data: &[u8], places: &[usize], mut offer: impl FnMut(f32, Shape)) {
    let mut room = Vec::with_capacity(PLACES * WINDOW);
    for mut s in wide_kinds(data, places) {
        let (width, phase) = (usize::from(s.width), s.skip as usize);
        // whatever is in here has to look like that
        let part = |place: usize| &data[place / width * width + phase..][..WINDOW / width * width];
        room.clear();
        places.iter().for_each(|p| room.extend_from_slice(part(*p)));
        s.skip = 0;
        if !settle(&mut s, &room) {
            continue;
        }
        let w = Wide::new(&s);
        let numbers = |place: &usize| -> (Vec<i32>, f32) {
            let v: Vec<i32> = part(*place).chunks_exact(width).map(|b| unsafe { w.get(b.as_ptr()) }.0).collect();
            let rest: u32 = v.iter().map(|x| w.rest_of(*x)).sum();
            let rest = rest as f32 / v.len() as f32;
            (v, rest)
        };
        let values: Vec<(Vec<i32>, f32)> = places.iter().map(numbers).collect();
        s.skip = phase as u32;
        for channels in [1, 2, 4, 6, 8] {
            let bits = cost_of_wide(&values, channels) / width as f32;
            offer(bits * (1.0 + 0.01 * channels as f32), Shape { channels: channels as u8, ..s });
        }
    }
}

#[inline(always)]
unsafe fn value_at(p: *const u8, s: &Shape) -> i32 {
    match (s.width, s.big) {
        (1, _) => i32::from(*p),
        (_, true) => i32::from(*p) << 8 | i32::from(*p.add(1)),
        _ => i32::from(load::<u16>(p)),
    }
}

/// Which is smoother, taking values as numbers from zero up or as two's complement?
unsafe fn looks_signed(data: *const u8, places: &[usize], s: &Shape) -> bool {
    let middle = if s.width == 1 { 0x80 } else { 0x8000 };
    let back = usize::from(s.width) * usize::from(s.channels);
    let (mut plain, mut folded) = (0u64, 0u64);
    for at in places {
        let at = at + s.skip as usize;
        for i in (0..WINDOW).step_by(usize::from(s.width)) {
            let (a, b) = (value_at(data.add(at + i), s), value_at(data.add(at + i - back), s));
            plain += u64::from((a - b).unsigned_abs());
            folded += u64::from(((a ^ middle) - (b ^ middle)).unsigned_abs());
        }
    }
    folded < plain
}

/// Average log2 of the error when a sample is predicted from the last ones alone, or with the help of a row above.
unsafe fn error_bits(data: *const u8, places: &[usize], s: &Shape, row: u32) -> f32 {
    const PART: usize = 128;
    let frame = usize::from(s.width) * usize::from(s.channels);
    let up = row as usize * frame;
    let flip = match (s.negative, s.width) {
        (false, _) => 0,
        (_, 1) => 0x80,
        _ => 0x8000,
    };
    let mut bits = 0.0f32;
    let mut parts = 0;
    for place in places {
        let p = data.add(place + s.skip as usize);
        for at in (0..WINDOW).step_by(PART) {
            let (mut a, mut b) = (0u64, 0u64);
            for i in (at..at + PART).step_by(usize::from(s.width)) {
                let v = |back: usize| value_at(p.add(i).sub(back), s) ^ flip;
                let (x, w) = (v(0), v(frame));
                if row != 0 {
                    let n = v(up);
                    a += u64::from((2 * x - w - n).unsigned_abs());
                    b += u64::from((x - w - n + v(up + frame)).unsigned_abs());
                } else {
                    a += u64::from((2 * x - 2 * w).unsigned_abs());
                    b += u64::from((x - 2 * w + v(2 * frame)).unsigned_abs());
                }
            }
            bits += (a.min(2 * b) as f32 + 1.0).log2();
            parts += 1;
        }
    }
    bits / parts as f32
}

/// The distance to the row above, in samples per channel; 0 when there is none that helps.
unsafe fn find_row(data: *const u8, size: usize, all_places: &[usize], s: &Shape) -> u32 {
    let frame = usize::from(s.width) * usize::from(s.channels);
    let most = (MAX_ROW as usize).min(size / 3 / frame).min((64 << 10) / frame);
    if most < 2 * MIN_ROW as usize {
        return 0;
    }
    const LOOK: usize = 256;
    const SPOTS: usize = 4;
    let spots: [*const u8; SPOTS] = core::array::from_fn(|k| {
        let at = most * frame + 64 + (size - most * frame - 64 - LOOK - 64) * k / SPOTS;
        data.add(s.skip as usize % frame + at / frame * frame)
    });
    unsafe fn difference<const WIDE: bool, const BIG: bool>(spots: &[*const u8; SPOTS], back: usize) -> u64 {
        let mut sum = _mm256_setzero_si256();
        for p in spots {
            for i in (0..LOOK).step_by(32) {
                sum = _mm256_add_epi32(sum, differences::<WIDE, BIG, false>(p.add(i), back));
            }
        }
        sum_u32(sum)
    }
    let (mut best, mut best_row) = (u64::MAX, 0);
    for r in MIN_ROW as usize..=most {
        let d = match (s.width, s.big) {
            (1, _) => difference::<false, false>(&spots, r * frame),
            (_, false) => difference::<true, false>(&spots, r * frame),
            _ => difference::<true, true>(&spots, r * frame),
        };
        // the rows further up look similar, too: a longer distance has to be clearly better
        if d + d / 64 < best {
            best = d;
            best_row = r as u32;
        }
    }
    // Anything that varies has some best distance; a row is one that improves the prediction. Noise can also make a
    // neighbour of the right distance look best.
    let places: Vec<usize> = all_places.iter().copied().filter(|p| *p > (best_row as usize + 4) * frame).collect();
    if places.is_empty() {
        return 0;
    }
    let mut bits = error_bits(data, &places, s, 0) - 0.04;
    let mut row = 0;
    for r in best_row.max(MIN_ROW + 2) - 2..=best_row + 2 {
        let b = error_bits(data, &places, s, r);
        if b < bits {
            bits = b;
            row = r;
        }
    }
    row
}

/// What samples some data could consist of.
#[derive(Default)]
pub struct Guess {
    /// One or two bytes that differ little from those before: that has always been good enough to go by.
    pub plain: Option<Shape>,
    /// What explains the data better, if there is anything: larger samples, or some that bend smoothly. Much looks like that at first which is something
    /// else, so this has to be tried.
    pub bold: Option<Shape>,
}
impl Guess {
    /// The better one first.
    pub fn all(&self) -> impl Iterator<Item = Shape> {
        self.bold.into_iter().chain(self.plain)
    }
}

/// Looks for samples in a piece of unknown data: how they are stored, where they begin, and how long a row is if it is
/// a picture. Takes little time for most other data.
pub fn guess(data: &[u8]) -> Guess {
    const MARGIN: usize = 64;
    if data.len() < 32 << 10 {
        return Guess::default();
    }
    let places: [usize; PLACES] =
        core::array::from_fn(|k| (MARGIN + (data.len() - WINDOW - 2 * MARGIN) * (2 * k + 1) / (2 * PLACES)) & !63);

    // what plain statistics of single bytes would give
    let mut count = [0u32; 256];
    for at in places {
        for b in &data[at..at + WINDOW] {
            count[usize::from(*b)] += 1;
        }
    }
    const ALL: f32 = (PLACES * WINDOW) as f32;
    let mut entropy = 0.0f32;
    for c in count {
        if c != 0 {
            entropy -= c as f32 / ALL * (c as f32 / ALL).log2();
        }
    }

    // bits for a byte with the best shape of each kind
    let (mut plain, mut bold) = ((1e9f32, Shape::default()), (1e9f32, Shape::default()));
    let offer = |best: &mut (f32, Shape), bits: f32, shape: Shape| {
        if bits < best.0 {
            *best = (bits, shape);
        }
    };
    for channels in 1..=4u8 {
        let (mut one, mut two) = (0.0f32, [[[0.0f32; 2]; 2]; 2]);
        let back = usize::from(channels);
        for at in places {
            unsafe {
                let p = data.as_ptr().add(at);
                one += cost::<false, false, false>(p, back);
                for phase in 0..2 {
                    let (p, back) = (p.add(phase), 2 * back);
                    two[0][phase][0] += cost::<true, false, false>(p, back);
                    two[0][phase][1] += cost::<true, false, true>(p, back);
                    two[1][phase][0] += cost::<true, true, false>(p, back);
                    two[1][phase][1] += cost::<true, true, true>(p, back);
                }
            }
        }
        // fewer channels are the simpler explanation
        let handicap = (1.0 + 0.01 * f32::from(channels)) / PLACES as f32;
        offer(&mut plain, one * handicap, Shape { width: 1, channels, ..Default::default() });
        for big in 0..2 {
            for phase in 0..2 {
                let shape = Shape { width: 2, big: big != 0, channels, skip: phase as u32, ..Default::default() };
                let [straight, bends] = two[big][phase];
                offer(&mut plain, straight * handicap, shape);
                // a sound that goes smoothly up and down differs much from sample to sample, but nearly as much as from the one before that
                offer(&mut bold, bends * handicap, shape);
            }
        }
    }
    let same = |a: &Shape, b: &Shape| (a.width, a.channels, a.big, a.skip) == (b.width, b.channels, b.big, b.skip);
    let mut is_larger = false;
    try_wide(data, &places, |bits, s| {
        // a simpler explanation wins if it is nearly as good
        if bits < bold.0.min(plain.0) * 0.97 {
            (bold, is_larger) = ((bits, s), true);
        }
    });
    // many bits of larger numbers are noise, whoever packs them
    let is_bold = bold.0 < entropy * if is_larger { 0.9 } else { 0.8 } && bold.0 < plain.0 && !same(&bold.1, &plain.1);
    let finish = |mut shape: Shape| unsafe {
        if shape.width <= 2 {
            shape.negative = looks_signed(data.as_ptr(), &places, &shape);
            shape.row = find_row(data.as_ptr(), data.len(), &places, &shape);
        }
        shape
    };
    Guess {
        plain: (plain.0.min(if same(&bold.1, &plain.1) { bold.0 } else { plain.0 }) <= entropy * 0.8)
            .then(|| finish(plain.1)),
        bold: is_bold.then(|| finish(bold.1)),
    }
}
