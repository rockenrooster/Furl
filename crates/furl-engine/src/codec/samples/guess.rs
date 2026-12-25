//! Finds out how unknown data stores its samples.
use core::arch::x86_64::*;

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
/// Sizes of the differences between two vectors of samples, added up in eight parts.
#[inline(always)]
unsafe fn differences<const WIDE: bool, const BIG: bool>(p: *const u8, back: usize) -> __m256i {
    let (mut a, mut b): (__m256i, __m256i) = (load(p), load(p.sub(back)));
    if !WIDE {
        return _mm256_sad_epu8(_mm256_abs_epi8(_mm256_sub_epi8(a, b)), _mm256_setzero_si256());
    }
    if BIG {
        a = swap(a);
        b = swap(b);
    }
    let d = _mm256_abs_epi16(_mm256_sub_epi16(a, b));
    _mm256_add_epi32(_mm256_and_si256(d, _mm256_set1_epi32(0xffff)), _mm256_srli_epi32::<16>(d))
}

/// Estimated bits per byte when every sample is predicted by the one `back` bytes before it. Differences wrap around,
/// so signs do not matter. Averages over short stretches, because the coder adapts to them as well.
unsafe fn cost<const WIDE: bool, const BIG: bool>(p: *const u8, back: usize) -> f32 {
    const STRETCH: usize = 64;
    let width = if WIDE { 2.0 } else { 1.0 };
    let mut bits = 0.0f32;
    for at in (0..WINDOW).step_by(STRETCH) {
        let sum: u64 = (at..at + STRETCH).step_by(32).map(|i| sum_u32(differences::<WIDE, BIG>(p.add(i), back))).sum();
        bits += (sum as f32 * width / STRETCH as f32 + 0.35).log2() + LAPLACE;
    }
    bits.max(0.0) / (WINDOW as f32 / STRETCH as f32) / width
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
                sum = _mm256_add_epi32(sum, differences::<WIDE, BIG>(p.add(i), back));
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

/// Looks for samples in a piece of unknown data: how they are stored, where they begin, and how long a row is if it is
/// a picture. None when it does not look like samples at all. Takes little time for most other data.
pub fn guess(data: &[u8]) -> Option<Shape> {
    const MARGIN: usize = 64;
    if data.len() < 32 << 10 {
        return None;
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

    let mut best = 1e9f32;
    let mut shape = Shape::default();
    let mut offer = |bits: f32, width: u8, big: bool, channels: u8, skip: u32| {
        if bits < best {
            best = bits;
            shape = Shape { width, big, negative: false, channels, row: 0, skip };
        }
    };
    for channels in 1..=4u8 {
        let (mut one, mut two) = (0.0f32, [[0.0f32; 2]; 2]);
        let back = usize::from(channels);
        for at in places {
            unsafe {
                let p = data.as_ptr().add(at);
                one += cost::<false, false>(p, back);
                for phase in 0..2 {
                    two[0][phase] += cost::<true, false>(p.add(phase), 2 * back);
                    two[1][phase] += cost::<true, true>(p.add(phase), 2 * back);
                }
            }
        }
        // fewer channels are the simpler explanation
        let handicap = 1.0 + 0.01 * f32::from(channels);
        offer(one / PLACES as f32 * handicap, 1, false, channels, 0);
        for big in 0..2 {
            for phase in 0..2 {
                offer(two[big][phase] / PLACES as f32 * handicap, 2, big != 0, channels, phase as u32);
            }
        }
    }
    if best > entropy * 0.8 {
        return None;
    }
    unsafe {
        shape.negative = looks_signed(data.as_ptr(), &places, &shape);
        shape.row = find_row(data.as_ptr(), data.len(), &places, &shape);
    }
    Some(shape)
}
