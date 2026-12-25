use core::arch::x86_64::*;

use super::lists::{BREAK, INSIDE, decode_list};
use super::*;
use crate::base::{SLACK, likely, load, store, unlikely};

/// What a segment consists of, with SLACK bytes behind every list.
struct Parts {
    tokens: *const u8,
    literals: *const u8,
    classes: *const u8,
    more_literals: *const u32,
    more_length: *const u32,
    bits: *const u8, // of the distances
    token_count: usize,
    literal_count: usize,
    bits_size: usize,
}

unsafe fn get_number(input: &mut *const u8, end: *const u8) -> usize {
    let mut v = 0;
    let mut shift = 0;
    while shift < 28 && *input < end {
        let b = usize::from(**input);
        *input = input.add(1);
        v |= (b & 127) << shift;
        if b < 128 {
            return v;
        }
        shift += 7;
    }
    *input = end;
    MAX_BLOCK + 1 // more than any list can have
}

/// Turns a list of rests into numbers, with a zero behind them. Returns how many there are, or None on truncation.
unsafe fn expand_rests(list: *mut u8, n: usize, to: *mut u32) -> Option<usize> {
    store::<u32>(list.add(n), 0);
    let mut count = 0;
    let mut i = 0;
    while i < n {
        let mut v = u32::from(*list.add(i));
        if unlikely(v == LONG_REST) {
            if i + 4 > n {
                return None;
            }
            v = load::<u32>(list.add(i + 1)) & 0xff_ffff;
            i += 3;
        }
        *to.add(count) = v;
        count += 1;
        i += 1;
    }
    *to.add(count) = 0;
    Some(count)
}

/// Marks where runs of literals begin and checks that the numbers of all things agree.
unsafe fn find_runs(p: &Parts, classes: usize, more_literals: usize, more_length: usize, places: *mut u16) -> bool {
    let mut i = 0;
    while i < p.literal_count + 2 {
        store(places.add(i).cast(), _mm256_set1_epi16(INSIDE as i16));
        i += 16;
    }
    let (mut at, mut fresh, mut a, mut b) = (0usize, 0, 0, 0);
    for i in 0..p.token_count {
        let t = TOKENS[usize::from(*p.tokens.add(i))];
        if unlikely(at > p.literal_count || a > more_literals) {
            return false;
        }
        *places.add(at) = BREAK;
        let more = usize::from(t.more & 1);
        at += usize::from(t.literals) + (*p.more_literals.add(a) as usize & 0usize.wrapping_sub(more));
        a += more;
        b += usize::from(t.more >> 1);
        fresh += usize::from(u32::from(t.source) == NEW);
    }
    if at > p.literal_count {
        return false;
    }
    *places.add(at) = BREAK;
    fresh == classes && a == more_literals && b == more_length
}

#[inline(always)]
unsafe fn copy16(to: *mut u8, from: *const u8) {
    store(to, load::<__m128i>(from));
}

/// How the last three distances (lanes 0 to 2) change when a sequence takes its distance from each source. A new one
/// waits in lane 3.
static MOVES: [[u8; 16]; 4] = {
    const LANES: [[u8; 4]; 4] = [[3, 0, 1, 3], [0, 1, 2, 3], [1, 0, 2, 3], [2, 0, 1, 3]];
    let mut m = [[0; 16]; 4];
    let mut s = 0;
    while s < 4 {
        let mut i = 0;
        while i < 16 {
            m[s][i] = LANES[s][i / 4] * 4 + i as u8 % 4;
            i += 1;
        }
        s += 1;
    }
    m
};

/// Restores out[begin, end) from its parts. False when a copy would come from outside or go there.
unsafe fn join(p: &Parts, out: *mut u8, begin: usize, end: usize, last: &mut __m128i) -> bool {
    let mut to = out.add(begin);
    let stop = out.add(end);
    let (mut literals, mut classes) = (p.literals, p.classes);
    let (mut more_literals, mut more_length) = (p.more_literals, p.more_length);
    let bits_end = p.bits_size * 8;
    let mut bit = 0usize;
    let mut distances = *last;
    let mut token = p.tokens;
    let tokens_end = token.add(p.token_count);
    while token < tokens_end {
        let t = *TOKENS.get_unchecked(usize::from(*token));
        token = token.add(1);
        let (more1, more2) = (usize::from(t.more & 1), usize::from(t.more >> 1));
        let n = usize::from(t.literals) + (*more_literals as usize & 0usize.wrapping_sub(more1));
        let length = usize::from(t.length) + (*more_length as usize & 0usize.wrapping_sub(more2));
        more_literals = more_literals.add(more1);
        more_length = more_length.add(more2);
        let fresh = u32::from(u32::from(t.source) == NEW);
        let c = *DISTANCES.get_unchecked(usize::from(*classes));
        classes = classes.add(fresh as usize);
        let v = c.base + (_bzhi_u32(load::<u32>(p.bits.add(bit >> 3)) >> (bit & 7), c.bits) << 2);
        bit += (c.bits & 0u32.wrapping_sub(fresh)) as usize;
        let change: __m128i = load(MOVES.get_unchecked(usize::from(t.source)).as_ptr());
        distances = _mm_shuffle_epi8(_mm_insert_epi32::<3>(distances, v as i32), change);
        let d = _mm_cvtsi128_si32(distances) as u32 as usize;
        let text = literals;
        let middle = to.wrapping_add(n);
        literals = literals.add(n);
        if unlikely(bit > bits_end || d.wrapping_sub(1) >= middle as usize - out as usize) {
            return false;
        }
        let from = middle.wrapping_sub(d);
        let room = stop as usize - to as usize;
        if likely(room >= n + length + 32) {
            copy16(to, text);
            if unlikely(n > 16) {
                let mut k = 16;
                while k < n {
                    copy16(to.add(k), text.add(k));
                    k += 16;
                }
            }
            if likely(d >= 16) {
                copy16(middle, from);
                copy16(middle.add(16), from.add(16));
                if unlikely(length > 32) {
                    let mut k = 32;
                    while k < length {
                        copy16(middle.add(k), from.add(k));
                        k += 16;
                    }
                }
            } else {
                for k in 0..length {
                    *middle.add(k) = *from.add(k);
                }
            }
        } else {
            if n + length > room {
                return false;
            }
            core::ptr::copy_nonoverlapping(text, to, n);
            for k in 0..length {
                *middle.add(k) = *from.add(k);
            }
        }
        to = middle.add(length);
    }
    *last = distances;
    let n = p.literal_count - literals.offset_from(p.literals) as usize;
    if n != stop as usize - to as usize {
        return false;
    }
    core::ptr::copy_nonoverlapping(literals, to, n);
    true
}

/// Restores exactly n bytes and writes nothing past them. False when the input is damaged.
///
/// # Safety
/// `input` can be read SLACK bytes past its end, and `out` has n bytes.
pub unsafe fn decode(input: *const u8, size: usize, out: *mut u8, n: usize, ws: &mut Workspace) -> bool {
    let end_of_input = input.add(size);
    let mut from = input;
    if n > MAX_BLOCK {
        return false;
    }
    let mut last = _mm_setr_epi32(1, 4, 8, 0);
    let mut begin = 0;
    while begin < n {
        let end = n.min(begin + SEGMENT);
        let size = end - begin;
        let mut number = || get_number(&mut from, end_of_input);
        let (token_count, literal_count, class_count) = (number(), number(), number());
        let (literal_rests, length_rests, bits_size) = (number(), number(), number());
        // a sequence covers at least two bytes
        if token_count > size / 2 || literal_count > size || class_count > token_count {
            return false;
        }
        if literal_rests > size || length_rests > size {
            return false;
        }

        let rests = literal_rests.max(length_rests) + SLACK;
        ws.parts.resize(3 * literal_count + token_count + class_count + 9 * rests + 8 * SLACK);
        let places: *mut u16 = ws.parts.mut_ptr().cast();
        let more_literals: *mut u32 = places.add((literal_count + SLACK) / 2 * 2).cast();
        let more_length = more_literals.add(rests);
        let list: *mut u8 = more_length.add(rests).cast();
        let tokens = list.add(rests);
        let classes = tokens.add(token_count + SLACK);
        let literals = classes.add(class_count + SLACK);

        let mut read = |places: *const u16, to: *mut u8, n: usize| {
            from = decode_list(from, end_of_input, places, to, n, &mut ws.tables);
            !from.is_null()
        };
        let none = core::ptr::null();
        if !read(none, tokens, token_count) || !read(none, list, literal_rests) {
            return false;
        }
        let Some(a) = expand_rests(list, literal_rests, more_literals) else {
            return false;
        };
        if !read(none, list, length_rests) {
            return false;
        }
        let Some(b) = expand_rests(list, length_rests, more_length) else {
            return false;
        };
        let mut p = Parts {
            tokens,
            literals,
            classes,
            more_literals,
            more_length,
            bits: none.cast(),
            token_count,
            literal_count,
            bits_size,
        };
        if !find_runs(&p, class_count, a, b, places) {
            return false;
        }
        if !read(places, literals, literal_count) || !read(none, classes, class_count) {
            return false;
        }
        *classes.add(class_count) = 0; // looked at after the last new distance, though not used
        if bits_size > end_of_input.offset_from(from) as usize {
            return false;
        }
        p.bits = from;
        from = from.add(bits_size);
        if !join(&p, out, begin, end, &mut last) {
            return false;
        }
        begin += SEGMENT;
    }
    from == end_of_input
}
