//! A suffix sorter that keeps everything in one plain suffix array. For small blocks, where the tables and queues of
//! `two_stage()` do not pay, and for texts that are too repetitive for it: takes linear time whatever the text.
//!
//! Suffixes are of type S if they are smaller than their right neighbour, else of type L; the last one is L. LMS
//! suffixes are those of type S whose left neighbour is of type L, at most half of all. Once they are in order, two
//! scans place all others, see scan_up() and scan_down().
//!
//! The LMS suffixes are sorted by their characters. Some may agree for very long. Those that agree up to where the next
//! LMS suffix is get the same name, which is their place in the order, and are left alone: whoever has the smaller name
//! is the smaller suffix, and between equal names the next LMS suffixes decide. So what remains is to sort the suffixes
//! of the string of names, the same problem again, but at most half as large.
use core::arch::x86_64::*;

use super::word_sort::{WORD_BASE, sort_words};
use super::{PieceFinder, Workspace, piece_size, prefetch, prefetch_write};
use crate::base::{likely, load, unlikely};

const PARTITION: usize = 1 << 15; // words that are sorted by sort_words() at once
const AHEAD: u32 = 48; // entries by which the scans look ahead to fetch the text
const ENOUGH: u32 = 64; // suffixes that agree in so many characters are candidates for the same name
const NONE: u32 = u32::MAX;
const OPEN: u64 = 1 << 32;

trait Symbol: Copy + Ord {
    const BYTES: bool;
    fn number(self) -> u32;
}
impl Symbol for u8 {
    const BYTES: bool = true;
    #[inline(always)]
    fn number(self) -> u32 {
        u32::from(self)
    }
}
impl Symbol for u32 {
    const BYTES: bool = false;
    #[inline(always)]
    fn number(self) -> u32 {
        self
    }
}

/// Sorts the suffixes of a string of bytes or names, s[0, n) with s[i] < symbols.
struct Level<S> {
    s: *const S,
    n: u32,
    symbols: u32,
    words: *mut u64, // for sorting: characters of a suffix and its number among the LMS suffixes
    scratch: *mut u64,
    order: *mut u32, // LMS suffixes in order
    place: *mut u64,
    begin: *mut u32,  // of the suffixes with a first symbol in the array
    middle: *mut u32, // of those of type S among them
    array: *mut u32,  // the suffix array, and one spare entry
    position: *mut u32,
    index_bits: u32,
    symbol_bits: u32,
    in_word: u32, // whole symbols in a word
    index_mask: u64,
    shared_names: bool,
}

fn level_memory(n: usize, symbols: usize) -> usize {
    2 * (n / 2 + 65) * size_of::<u64>() + (symbols + 1) * 2 * size_of::<u64>() + (n + 18) * size_of::<u32>()
}

impl<S: Symbol> Level<S> {
    /// `memory` is aligned to 64 bytes.
    unsafe fn new(s: *const S, n: u32, symbols: u32, memory: *mut u8) -> Self {
        let most = n as usize / 2 + 1; // LMS suffixes
        let words: *mut u64 = memory.cast();
        let scratch = words.add(most + 64);
        let place = scratch.add(most + 64);
        let begin: *mut u32 = place.add(symbols as usize + 1).cast();
        let middle = begin.add(symbols as usize + 1);
        let array = middle.add(symbols as usize + 1);
        Self {
            s,
            n,
            symbols,
            words,
            scratch,
            order: scratch.cast(), // when the words are not needed any more
            place,
            begin,
            middle,
            array,
            position: array, // and the names behind the positions, until the array is needed
            index_bits: 0,
            symbol_bits: 8,
            in_word: 0,
            index_mask: 0,
            shared_names: false,
        }
    }
    #[inline(always)]
    unsafe fn at(&self, i: u32) -> S {
        *self.s.add(i as usize)
    }

    /// Returns the suffix array, which lies in the memory.
    unsafe fn sort(&mut self) -> *const u32 {
        let m = self.sort_lms();
        self.scan_up(m);
        self.scan_down(|_| (), |_, _| ());
        self.array
    }
    /// Writes the transform of the text, see bwt::forward.
    unsafe fn transform(&mut self, out: *mut u8, starts: &mut [u32]) {
        let m = self.sort_lms();
        self.scan_up(m);
        let mut to = out.add(self.n as usize);
        let put = |c: u32| {
            to = to.sub(1);
            *to = c as u8;
        };
        if starts.len() > 1 {
            let pieces = PieceFinder::new(piece_size(self.n as usize, starts.len()));
            self.scan_down(put, |position, row| {
                if let Some(k) = pieces.at(position) {
                    starts[k as usize] = row + 1;
                }
            });
        } else {
            self.scan_down(put, |position, row| {
                if unlikely(position == 0) {
                    starts[0] = row + 1;
                }
            });
        }
        *out = self.at(self.n - 1).number() as u8; // the sentinel's row; that of the whole text was left out
    }

    /// Fills `order` with the positions of the LMS suffixes in the right order. Returns their number.
    unsafe fn sort_lms(&mut self) -> u32 {
        self.count();
        let m = self.find_lms();
        if m == 0 {
            return 0;
        }
        self.index_bits = 32 - m.leading_zeros();
        self.index_mask = (1 << self.index_bits) - 1;
        if !S::BYTES {
            self.symbol_bits = 32 - self.symbols.leading_zeros(); // names go up by one: 0 is the end
        }
        self.in_word = (61 - self.index_bits) / self.symbol_bits;
        let (words, position, mask) = (self.words, self.position, self.index_mask);
        let count = m as usize;
        for i in 0..count {
            *words.add(i) = WORD_BASE | (self.key(*position.add(i)) >> 3 & !mask) | i as u64;
        }
        core::ptr::write_bytes(words.add(count), 0, 64); // sort_words() looks behind the end
        core::ptr::write_bytes(self.scratch, 0, count.min(PARTITION) + 64);
        self.sort_all_words(words, count, 0);
        let index = |i: usize| (*words.add(i) & mask) as usize;
        if !self.settle(count) {
            for i in 0..count {
                prefetch(position.add(index(i + 32)));
                *self.order.add(i) = *position.add(index(i));
            }
            return m;
        }
        let names = position.add(count);
        let mut different = 0u32;
        for i in 0..count {
            prefetch_write(names.add(index(i + 32)));
            different += u32::from(!self.has_same_name(*words.add(i)));
            *names.add(index(i)) = different - 1;
        }
        let mut memory = Workspace::default();
        let room = memory.reserve(level_memory(count, different as usize));
        let sorted = Level::<u32>::new(names, m, different, room).sort();
        for i in 0..count {
            prefetch(position.add(*sorted.add((i + 32).min(count - 1)) as usize));
            *self.order.add(i) = *position.add(*sorted.add(i) as usize);
        }
        m
    }

    unsafe fn count(&mut self) {
        let begin = self.begin;
        let symbols = self.symbols as usize;
        core::ptr::write_bytes(begin, 0, symbols + 1);
        if S::BYTES {
            let text = core::slice::from_raw_parts(self.s.cast::<u8>(), self.n as usize);
            for (a, c) in super::super::text::lzp::histogram(text).into_iter().enumerate() {
                *begin.add(a) = c;
            }
        } else {
            for i in 0..self.n {
                *begin.add(self.at(i).number() as usize) += 1;
            }
        }
        let mut sum = 0;
        for a in 0..=symbols {
            let c = *begin.add(a);
            *begin.add(a) = sum;
            sum += c;
        }
    }

    /// Collects the positions of the LMS suffixes in ascending order. Each is the first place of a valley: behind a
    /// descent, and before an ascent.
    unsafe fn find_lms(&mut self) -> u32 {
        let (mut m, mut valley) = (0u32, NONE);
        for i in 1..self.n {
            let (before, here) = (self.at(i - 1), self.at(i));
            *self.position.add(m as usize) = valley;
            let found = (here > before) & (valley != NONE);
            m += u32::from(found);
            valley = if here < before {
                i
            } else if found {
                NONE
            } else {
                valley
            };
        }
        m
    }

    /// The first characters of a suffix as a number that compares like them, zeros behind the end.
    #[inline(always)]
    unsafe fn key(&self, p: u32) -> u64 {
        let n = self.n;
        if S::BYTES {
            let text = self.s.cast::<u8>();
            if likely(p + 8 <= n) {
                return load::<u64>(text.add(p as usize)).swap_bytes();
            }
            if p >= n { 0 } else { load::<u64>(text.add(p as usize)).swap_bytes() & u64::MAX << (8 * (8 - (n - p))) }
        } else {
            let mut k = 0;
            for i in 0..self.in_word {
                let x = if p + i < n { u64::from(self.at(p + i).number()) + 1 } else { 0 };
                k = k << self.symbol_bits | x;
            }
            k << (64 - self.in_word * self.symbol_bits)
        }
    }
    #[inline(always)]
    unsafe fn position_of(&self, word: u64) -> u32 {
        *self.position.add((word & self.index_mask) as usize)
    }

    /// sort_words() for any number of words. Many words are first distributed by their leading bits, until the parts
    /// fit the cache or have all the same characters, which happens soon in repetitive texts. `scratch` is only clean,
    /// as sort_words() needs it, up to PARTITION words.
    unsafe fn sort_all_words(&self, w: *mut u64, count: usize, level: u32) {
        let scratch = self.scratch;
        if count <= PARTITION || level == 6 {
            if count > PARTITION {
                core::ptr::write_bytes(scratch, 0, count + 64);
            }
            return sort_words(w, count, scratch, true);
        }
        let first = *w;
        let differ = (0..count).fold(0, |d, i| d | (*w.add(i) ^ first));
        if differ <= self.index_mask {
            return; // the numbers are in order from the start
        }
        const BITS: u32 = 9;
        const MASK: u64 = (1 << BITS) - 1;
        let shift = (64 - differ.leading_zeros()).saturating_sub(BITS);
        let digit = |x: u64| (x >> shift & MASK) as usize;
        let mut end = [0u32; (1 << BITS) + 1];
        for i in 0..count {
            end[digit(*w.add(i)) + 1] += 1;
        }
        for b in 0..1 << BITS {
            end[b + 1] += end[b];
        }
        let mut next = end;
        for i in 0..count {
            let x = *w.add(i);
            let to = &mut next[digit(x)];
            *scratch.add(*to as usize) = x;
            *to += 1;
        }
        core::ptr::copy_nonoverlapping(scratch, w, count);
        core::ptr::write_bytes(scratch, 0, PARTITION + 64);
        for b in 0..1 << BITS {
            let (from, to) = (end[b] as usize, end[b + 1] as usize);
            if to - from > 1 {
                self.sort_all_words(w.add(from), to - from, level + 1);
            }
        }
    }

    /// Length of the common prefix of two suffixes, known to be at least `depth`. Any number from `limit` up stands for
    /// `limit` or more.
    unsafe fn common_prefix(&self, a: u32, b: u32, mut depth: u32, limit: u32) -> u32 {
        let step = 32 / size_of::<S>() as u32;
        let room = self.n - a.max(b);
        let at = |p: u32, d: u32| load::<__m256i>(self.s.add((p + d) as usize).cast());
        while depth < limit && depth + step <= room {
            let same = _mm256_cmpeq_epi8(at(a, depth), at(b, depth));
            let m = !(_mm256_movemask_epi8(same) as u32);
            if m != 0 {
                return depth + m.trailing_zeros() / size_of::<S>() as u32;
            }
            depth += step;
        }
        while depth < limit && depth < room && self.at(a + depth) == self.at(b + depth) {
            depth += 1;
        }
        depth
    }
    /// How many characters another suffix must share with LMS suffix p to have its next LMS suffix at the same place.
    unsafe fn reach(&self, p: u32) -> u32 {
        let mut i = p + 1;
        while i < self.n && self.at(i) >= self.at(i - 1) {
            i += 1; // up to the next descent,
        }
        while i < self.n && self.at(i) <= self.at(i - 1) {
            i += 1; // and to the ascent that ends the valley behind it
        }
        if i < self.n { i - p + 1 } else { NONE } // no other suffix agrees with the last one to the end
    }

    /// The words get a mark in place of their characters when they have the same name as the one before them.
    fn has_same_name(&self, word: u64) -> bool {
        word >> self.index_bits == 1
    }

    /// Sorts what the words do not tell apart yet. True if some suffixes have got the same name.
    unsafe fn settle(&mut self, m: usize) -> bool {
        self.shared_names = false;
        let words = self.words;
        let mut fetched = 0;
        let mut i = 0;
        while i + 1 < m {
            let mut end = i + 1;
            while end < m && *words.add(end) ^ *words.add(i) <= self.index_mask {
                end += 1;
            }
            if end - i > 1 {
                if m > PARTITION {
                    // the text may not be in the cache
                    for k in i.max(fetched)..(end + 24).min(m) {
                        prefetch(self.s.add(self.position_of(*words.add(k)) as usize));
                    }
                    fetched = (end + 24).min(m);
                }
                self.sort_group(words.add(i), end - i, 0, ENOUGH);
            }
            i = end;
        }
        self.shared_names
    }

    /// Sorts suffixes that agree in `depth` characters, until they agree in `enough`.
    unsafe fn sort_group(&mut self, mut w: *mut u64, mut count: usize, mut depth: u32, mut enough: u32) {
        let (mask, bits) = (self.index_mask, self.index_bits);
        while count > 1 {
            let first = self.position_of(*w);
            if depth >= enough {
                enough = self.reach(first);
                if depth >= enough {
                    *w &= mask;
                    for i in 1..count {
                        *w.add(i) = (*w.add(i) & mask) | 1 << bits;
                    }
                    self.shared_names = true;
                    return;
                }
            }
            if count == 2 {
                let other = self.position_of(*w.add(1));
                let common = self.common_prefix(first, other, depth, enough);
                if common >= enough {
                    depth = common;
                    continue;
                }
                if self.is_less(other, first, common) {
                    core::ptr::swap(w, w.add(1));
                }
                return;
            }
            // Compare all of them with the first one. The rank tells where they differ from it, and in which direction:
            // it grows with the suffixes, and is `enough` for those that do not differ.
            let with_rank = |word: u64, rank: u64| WORD_BASE | rank << bits | (word & mask);
            let (mut least, mut number) = (enough, 0); // shortest common prefix, and how many have it
            let mut ends = false; // one of these reaches the end of the text there
            *w = with_rank(*w, u64::from(enough));
            for i in 1..count {
                if count > 64 {
                    // smaller groups are fetched by settle()
                    prefetch(self.position.add((*w.add((i + 64).min(count - 1)) & mask) as usize));
                    let later = self.position_of(*w.add((i + 32).min(count - 1)));
                    prefetch(self.s.wrapping_add(later as usize + depth as usize));
                }
                let word = *w.add(i);
                let p = self.position_of(word);
                let common = self.common_prefix(first, p, depth, enough);
                if common >= enough {
                    *w.add(i) = with_rank(word, u64::from(enough));
                    continue;
                }
                let rank = if self.is_less(p, first, common) {
                    u64::from(common)
                } else {
                    2 * u64::from(enough) - u64::from(common)
                };
                *w.add(i) = with_rank(word, rank);
                if common < least {
                    least = common;
                    number = 0;
                    ends = false;
                }
                number += usize::from(common == least);
                ends |= common == least && first.max(p) + common == self.n;
            }
            if number == 0 {
                depth = enough;
                continue;
            }
            // If many differ at the same place, sort by the characters from there on. Else by rank: that tells the few
            // from the many at once, however different the places are.
            let by_characters = number >= count / 8 && !ends;
            if by_characters {
                for i in 0..count {
                    let word = *w.add(i);
                    *w.add(i) = WORD_BASE | (self.key(self.position_of(word) + least) >> 3 & !mask) | (word & mask);
                }
            }
            self.sort_all_words(w, count, 0);
            let in_word = self.in_word;
            let depth_of = |word: u64| {
                if by_characters {
                    return least + in_word;
                }
                let rank = (word ^ WORD_BASE) >> bits;
                (if rank <= u64::from(enough) { rank } else { 2 * u64::from(enough) - rank }) as u32
            };
            // Groups that are still equal: recurse, except for the largest one, which is the next round.
            let (mut largest, mut size) = (0, 1);
            let mut i = 0;
            while i + 1 < count {
                let mut end = i + 1;
                while end < count && *w.add(end) ^ *w.add(i) <= mask {
                    end += 1;
                }
                let (mut at, mut members) = (i, end - i);
                if members > size {
                    core::mem::swap(&mut at, &mut largest);
                    core::mem::swap(&mut members, &mut size);
                }
                if members > 1 {
                    self.sort_group(w.add(at), members, depth_of(*w.add(at)), enough);
                }
                i = end;
            }
            if size > 1 {
                depth = depth_of(*w.add(largest));
            }
            w = w.add(largest);
            count = size;
        }
    }
    /// Compares two suffixes with a common prefix of exactly `common` characters.
    #[inline(always)]
    unsafe fn is_less(&self, a: u32, b: u32, common: u32) -> bool {
        a + common >= self.n || (b + common < self.n && self.at(a + common) < self.at(b + common))
    }

    /// Goes through the array from the smallest suffix up and places all suffixes of type L: each one follows from its
    /// smaller right neighbour. A symbol is closed when the scan has passed its suffixes of type L; from then on what
    /// comes for it is of type S, and goes nowhere. So nothing depends on types that a branch would have to predict.
    /// place[x] is where the next suffix with first symbol x goes, plus OPEN as long as x is open.
    unsafe fn scan_up(&mut self, m: u32) {
        let (s, n, symbols) = (self.s, self.n, self.symbols as usize);
        let (begin, place, array) = (self.begin.cast_const(), self.place, self.array);
        for a in 0..symbols {
            *place.add(a) = u64::from(*begin.add(a)) | OPEN;
        }
        let place_left_of = |j: u32| {
            if unlikely(j == 0) {
                return;
            }
            let x = (*s.add(j as usize - 1)).number() as usize;
            let at = *place.add(x);
            *array.add(at as u32 as usize) = j - 1;
            *place.add(x) = at + (at >> 32);
        };
        place_left_of(n); // follows from the sentinel
        let mut lms = self.order.cast_const();
        let lms_end = lms.add(m as usize);
        for a in 0..symbols {
            let mut i = *begin.add(a);
            while i < *place.add(a) as u32 {
                if let Some(later_i) = i.checked_add(AHEAD).filter(|&k| k < *place.add(a) as u32) {
                    let later = *array.add(later_i as usize);
                    prefetch(s.wrapping_add(later as usize).wrapping_sub(1));
                }
                place_left_of(*array.add(i as usize));
                i += 1;
            }
            *self.middle.add(a) = *place.add(a) as u32;
            *place.add(a) = u64::from(n); // a spare entry behind the array
            while lms != lms_end && (*s.add(*lms as usize)).number() as usize == a {
                let later = *lms.add((AHEAD as usize).min(lms_end.offset_from(lms) as usize - 1));
                prefetch(s.wrapping_add(later as usize).wrapping_sub(1));
                place_left_of(*lms);
                lms = lms.add(1);
            }
        }
    }
    /// The same from the largest suffix down for type S. By then everything is known about a suffix when the scan gets
    /// to it: calls note(position, place in the array) and put(character before it).
    unsafe fn scan_down(&mut self, mut put: impl FnMut(u32), mut note: impl FnMut(u32, u32)) {
        let (s, n, symbols) = (self.s, self.n, self.symbols as usize);
        let (begin, place, array) = (self.begin.cast_const(), self.place, self.array);
        for a in 0..symbols {
            *place.add(a) = u64::from(*begin.add(a + 1)) | OPEN;
        }
        let mut handle = |i: u32, floor: u32| {
            if let Some(later_i) = i.checked_sub(AHEAD).filter(|&k| k >= floor) {
                let later = *array.add(later_i as usize);
                prefetch(s.wrapping_add(later as usize).wrapping_sub(1));
            }
            let j = *array.add(i as usize);
            note(j, i);
            if unlikely(j == 0) {
                return;
            }
            let x = (*s.add(j as usize - 1)).number();
            put(x);
            let x = x as usize;
            let at = *place.add(x) - (*place.add(x) >> 32);
            *array.add(at as u32 as usize) = j - 1;
            *place.add(x) = at;
        };
        for a in (0..symbols).rev() {
            let mut i = *begin.add(a + 1);
            while i > *place.add(a) as u32 {
                i -= 1;
                let floor = *place.add(a) as u32;
                handle(i, floor);
            }
            *place.add(a) = u64::from(n);
            let mut i = *self.middle.add(a);
            let floor = *begin.add(a);
            while i > floor {
                i -= 1;
                handle(i, floor);
            }
        }
    }
}

pub fn memory(n: usize) -> usize {
    level_memory(n, 256)
}

/// Writes the transform as described for bwt::forward, except that empty pieces keep what `starts` holds. `memory` is
/// aligned to 64 bytes. n >= 1. Very repetitive texts need some more memory.
pub unsafe fn sort(text: *const u8, n: usize, out: *mut u8, starts: &mut [u32], memory: *mut u8) {
    Level::new(text, n as u32, 256, memory).transform(out, starts);
}
