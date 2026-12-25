//! Removes long repeats that a context hash can predict, before the block sort.
//!
//! At chosen positions the last six bytes select the place where the same six bytes were seen last. If at least
//! `min_length` bytes agree from there, they are replaced by an escape and a length; no offset is needed because the
//! decoder keeps the same table. This bounds the repeats the sorter has to deal with and shrinks its input.
//!
//! Only about every fourth position is considered, chosen by the four bytes before it, so both sides find the same
//! ones and most of the data is merely skimmed. Runs and short periods are always considered.
use core::arch::x86_64::*;

use crate::base::{Buffer, likely, load, store, unlikely};

/// Smallest usable `min_length`; multiples of 8 up to 2040.
pub const LZP_SHORTEST: u32 = 32;

#[derive(Default)]
pub struct Workspace {
    table: Buffer<u32>,
}

/// Output never exceeds this (only escapes of the rarest byte expand).
pub const fn bound(n: usize) -> usize {
    n + n / 64 + 256
}

const HASH_BITS: u32 = 16;
const FIRST: usize = 8; // positions before this have no context
const SHORT: u32 = 200; // lengths up to here take one byte
const LONGEST: u32 = (54 << 12) + 4095; // largest codable excess over the minimum

/// Place in the table for the six bytes before p; p - 8 must be readable.
#[inline(always)]
unsafe fn context(p: *const u8) -> usize {
    ((load::<u64>(p.sub(8)) >> 16).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - HASH_BITS)) as usize
}

/// Bit k is set when position p + k is considered, k < 8. Reads [p - 8, p + 8).
#[inline(always)]
unsafe fn considered(p: *const u8) -> u32 {
    // the four bytes before each of the eight positions, and the four before those
    let spread = _mm256_setr_epi8(
        0, 1, 2, 3, 1, 2, 3, 4, 2, 3, 4, 5, 3, 4, 5, 6, 4, 5, 6, 7, 5, 6, 7, 8, 6, 7, 8, 9, 7, 8, 9, 10,
    );
    let last = _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(load(p.sub(4))), spread);
    let before = _mm256_shuffle_epi8(_mm256_broadcastsi128_si256(load(p.sub(8))), spread);
    let mixed = _mm256_mullo_epi32(last, _mm256_set1_epi32(0x9E37_79B1u32 as i32));
    let chosen = _mm256_cmpeq_epi32(_mm256_srli_epi32::<30>(mixed), _mm256_setzero_si256());
    let periodic = _mm256_cmpeq_epi32(last, before);
    _mm256_movemask_ps(_mm256_castsi256_ps(_mm256_or_si256(chosen, periodic))) as u32
}

#[inline(always)]
unsafe fn common(mut a: *const u8, mut b: *const u8, b_end: *const u8) -> usize {
    let s = b;
    while b.add(32) <= b_end {
        let ne = !(_mm256_movemask_epi8(_mm256_cmpeq_epi8(load(a), load(b))) as u32);
        if ne != 0 {
            return b.offset_from(s) as usize + ne.trailing_zeros() as usize;
        }
        a = a.add(32);
        b = b.add(32);
    }
    while b < b_end && *a == *b {
        a = a.add(1);
        b = b.add(1);
    }
    b.offset_from(s) as usize
}

fn cleared_table(ws: &mut Workspace) -> *mut u32 {
    ws.table.resize(1 << HASH_BITS);
    ws.table.fill_with_zeros();
    ws.table.mut_ptr()
}

/// Counts bytes; several histograms avoid stalls on repeated ones.
pub(crate) fn histogram(data: &[u8]) -> [u32; 256] {
    let mut h = [[0u32; 256]; 4];
    let (words, rest) = data.as_chunks::<8>();
    for w in words {
        let v = u64::from_le_bytes(*w);
        h[0][(v & 255) as usize] += 1;
        h[1][(v >> 8 & 255) as usize] += 1;
        h[2][(v >> 16 & 255) as usize] += 1;
        h[3][(v >> 24 & 255) as usize] += 1;
        h[0][(v >> 32 & 255) as usize] += 1;
        h[1][(v >> 40 & 255) as usize] += 1;
        h[2][(v >> 48 & 255) as usize] += 1;
        h[3][(v >> 56) as usize] += 1;
    }
    for b in rest {
        h[0][usize::from(*b)] += 1;
    }
    core::array::from_fn(|c| h[0][c] + h[1][c] + h[2][c] + h[3][c])
}

/// Least frequent byte, and whether it occurs at all.
fn rarest(data: &[u8]) -> (u8, bool) {
    let h = histogram(data);
    let best = (0..256).min_by_key(|c| h[*c]).unwrap_or(0);
    (best as u8, h[best] != 0)
}

#[inline(always)]
unsafe fn copy_wide(to: *mut u8, from: *const u8, n: usize) {
    let mut k = 0;
    while k < n {
        store(to.add(k), load::<__m256i>(from.add(k)));
        k += 32;
    }
}

/// Returns the output size; two header bytes hold the escape symbol and min_length / 8. With `if_promising` it stops
/// and returns n when the first eighth has shown next to no repeats.
///
/// # Safety
/// `input` can be read SLACK bytes past n, and `out` has bound(n) bytes and SLACK more.
pub unsafe fn encode(
    input: *const u8, n: usize, min_length: u32, out: *mut u8, ws: &mut Workspace, if_promising: bool,
) -> usize {
    let (esc, escape_needed) = rarest(core::slice::from_raw_parts(input, n));
    let mut o = out;
    *o = esc;
    *o.add(1) = (min_length / 8) as u8;
    o = o.add(2);
    let literals = |mut o: *mut u8, from: usize, to: usize| -> *mut u8 {
        if likely(!escape_needed) {
            copy_wide(o, input.add(from), to - from);
            return o.add(to - from);
        }
        for i in from..to {
            let c = *input.add(i);
            *o = c;
            o = o.add(1);
            if unlikely(c == esc) {
                *o = 0;
                o = o.add(1);
            }
        }
        o
    };
    let table = cleared_table(ws);
    let end = input.add(n);
    let min = min_length as usize;
    let mut written = 0; // everything before is in the output, and no match may start before
    let mut saved = 0;
    let probe = if if_promising { FIRST + n / 64 * 8 } else { usize::MAX };
    let mut base = FIRST;
    while base < n {
        if unlikely(base == probe && saved < base / 64) {
            return n;
        }
        let mut m = considered(input.add(base));
        while m != 0 {
            let i = base + m.trailing_zeros() as usize;
            m &= m - 1;
            if unlikely(i >= n) {
                break;
            }
            let slot = table.add(context(input.add(i)));
            let cand = *slot as usize;
            *slot = i as u32;
            if i < written || cand == 0 {
                continue;
            }
            let eq = _mm256_movemask_epi8(_mm256_cmpeq_epi8(load(input.add(i)), load(input.add(cand)))) as u32;
            if likely(eq != !0 || i + min > n) {
                continue;
            }
            let len = (32 + common(input.add(cand + 32), input.add(i + 32), end)).min(min + LONGEST as usize);
            if len < min || i + len > n {
                continue;
            }
            o = literals(o, written, i);
            let x = (len - min) as u32;
            *o = esc;
            if x < SHORT {
                *o.add(1) = (1 + x) as u8;
                o = o.add(2);
            } else {
                *o.add(1) = (1 + SHORT + (x >> 12)) as u8;
                *o.add(2) = (x >> 6 & 63) as u8;
                *o.add(3) = (x & 63) as u8;
                o = o.add(4);
            }
            written = i + len;
            saved += len;
        }
        base += 8;
    }
    if written < n {
        o = literals(o, written, n);
    }
    o.offset_from(out) as usize
}

/// Restores the original into out (at most `capacity` bytes, SLACK more are clobbered) and returns its size, or None
/// when the input is damaged.
///
/// # Safety
/// `input` can be read SLACK bytes past n, and `out` has `capacity` + SLACK bytes.
pub unsafe fn decode(input: *const u8, n: usize, out: *mut u8, capacity: usize, ws: &mut Workspace) -> Option<usize> {
    if n < 2 {
        return None;
    }
    let esc = *input;
    let min_length = usize::from(*input.add(1)) * 8;
    if min_length < LZP_SHORTEST as usize {
        return None;
    }
    let mut p = input.add(2);
    let end = input.add(n);
    let mut o = 0usize;
    let table = cleared_table(ws);
    let esc32 = _mm256_set1_epi8(esc as i8);

    // Enters the considered positions before `limit` that are not in the table yet. Whether a position is considered
    // depends only on the bytes before it, which are all there by then.
    let mut next = FIRST;
    let enter = |base: usize, mut m: u32| {
        while m != 0 {
            let i = base + m.trailing_zeros() as usize;
            m &= m - 1;
            *table.add(context(out.add(i))) = i as u32;
        }
    };

    while p < end {
        // literal run up to the next escape
        loop {
            let v: __m256i = load(p);
            let hit = _mm256_movemask_epi8(_mm256_cmpeq_epi8(v, esc32)) as u32;
            let mut take = if hit != 0 { hit.trailing_zeros() as usize } else { 32 };
            take = take.min(end.offset_from(p) as usize);
            if unlikely(take > capacity - o) {
                return None;
            }
            store(out.add(o), v);
            o += take;
            p = p.add(take);
            if hit != 0 || p >= end {
                break;
            }
        }
        if p >= end {
            break;
        }
        p = p.add(1); // the escape
        if unlikely(p >= end) {
            return None;
        }
        let code = u32::from(*p);
        p = p.add(1);
        if code == 0 {
            if unlikely(o == capacity) {
                return None;
            }
            *out.add(o) = esc;
            o += 1;
            continue;
        }
        if unlikely(o < FIRST) {
            return None;
        }
        let mut x = code - 1;
        if x >= SHORT {
            if unlikely((end.offset_from(p) as usize) < 2) {
                return None;
            }
            x = (x - SHORT) << 12 | (u32::from(*p) & 63) << 6 | (u32::from(*p.add(1)) & 63);
            p = p.add(2);
        }
        let len = min_length + x as usize;
        if unlikely(len > capacity - o) {
            return None;
        }
        while next + 8 <= o {
            enter(next, considered(out.add(next)));
            next += 8;
        }
        if next < o {
            enter(next, considered(out.add(next)) & ((1 << (o - next)) - 1));
        }
        let slot = table.add(context(out.add(o)));
        let from = *slot as usize;
        *slot = o as u32;
        next = o + 1;
        if unlikely(from == 0 || from >= o) {
            return None;
        }
        // the source may overlap the destination, then the copy has to proceed in steps of the distance
        if likely(o - from >= 32) {
            copy_wide(out.add(o), out.add(from), len);
        } else {
            for k in 0..len {
                *out.add(o + k) = *out.add(from + k);
            }
        }
        o += len;
    }
    Some(o)
}
