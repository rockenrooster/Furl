//! The inverse of the transform.
//!
//! Number the rows 1 to n (row 0 belongs to the sentinel). Row r starts with some character of the text, and the suffix
//! one further on has row next(r). Both follow from the transform alone: its k-th 'x' belongs to the k-th row that
//! starts with 'x'. Decoding a piece is then a walk from row to row, and since every step may miss the cache, a thread
//! walks through several pieces by turns.
//!
//! There are three kinds of tables:
//!  - Plain: next(r) and the character of row r in 32 bits. Quick to build, one access per byte.
//!  - Pairs: next(next(r)) and the second character; the first one follows from r, because rows are sorted by it. One
//!    access per two bytes, but it takes much longer to build. For threads that work on a block each.
//!  - Packed: like the plain one in half the space, but slower to build. For threads that share the work on a large
//!    block, when a plain table would not fit the cache they have in common.
use core::arch::x86_64::*;
use core::marker::PhantomData;
use core::sync::atomic::AtomicU32;
use core::sync::atomic::Ordering::{AcqRel, Relaxed};

use super::{CHECKS, MAX_BLOCK, MAX_LANES, Workspace, piece_size, prefetch, prefetch_write, tell, wait_until};
use crate::base::{likely, load, store, unlikely};
use crate::codec::text::lzp::histogram;

type Counts = [u32; 256];

struct Pieces {
    size: usize,  // of all but the last
    count: usize, // of those that are not empty
    last: usize,  // size of the last one
}
impl Pieces {
    fn new(n: usize, lanes: usize) -> Self {
        let size = piece_size(n, lanes);
        let count = n.div_ceil(size);
        Self { size, count, last: n - (count - 1) * size }
    }
}

/// Whether starting points can be right for a block. If they are not, chains would lead out of it.
pub fn plausible(n: usize, starts: &[u32]) -> bool {
    n <= MAX_BLOCK
        && (1..=MAX_LANES).contains(&starts.len())
        && (n == 0 || starts[..Pieces::new(n, starts.len()).count].iter().all(|s| (s.wrapping_sub(1) as usize) < n))
}

// ---- the transform in parts
//
// So that several threads can fill a table. Part p enters the rows whose next row, less 1, is in [p, p + 1) * size.
// Their characters follow each other in the transform; part 0 begins with the last character of the text, which has no
// next row.

#[derive(Clone, Copy)]
struct Parts {
    n: u32,
    size: u32,
    count: u32,
    text_row: u32, // row of the whole text, less 1; nobody's next row
    /// [part][c]: first row, less 1, of the c's that come from a part; behind the last part, the end of all c's.
    rows: *mut Counts,
}
impl Parts {
    fn new(n: u32, size: u32, primary: u32) -> Self {
        Self { n, size, count: n.div_ceil(size), text_row: primary - 1, rows: core::ptr::null_mut() }
    }
    fn bytes(&self) -> usize {
        (self.count as usize + 1) * size_of::<Counts>()
    }
    fn begin_in_transform(&self, part: u32) -> u32 {
        let next = self.n.min(part * self.size);
        if part != 0 { next + u32::from(next <= self.text_row) } else { 0 }
    }
    #[inline(always)]
    unsafe fn row(&self, part: u32, c: u32) -> u32 {
        *self.rows.add(part as usize).cast::<u32>().add(c as usize)
    }
}

unsafe fn bytes_of<'a>(p: *const u8, begin: u32, end: u32) -> &'a [u8] {
    core::slice::from_raw_parts(p.add(begin as usize), (end - begin) as usize)
}
unsafe fn count_part(parts: &Parts, bwt: *const u8, part: u32) {
    let (begin, end) = (parts.begin_in_transform(part), parts.begin_in_transform(part + 1));
    *parts.rows.add(part as usize) = histogram(bytes_of(bwt, begin, end));
}
/// Makes rows of the counts.
unsafe fn add_up(parts: &Parts) {
    let all = core::slice::from_raw_parts_mut(parts.rows, parts.count as usize + 1);
    let (counts, ends) = all.split_at_mut(parts.count as usize);
    let mut sum = [0u32; 256];
    for part in counts.iter() {
        for (s, c) in sum.iter_mut().zip(part) {
            *s += c;
        }
    }
    make_begins(&mut sum);
    for part in counts {
        for (s, c) in sum.iter_mut().zip(part) {
            let count = *c;
            *c = *s;
            *s += count;
        }
    }
    ends[0] = sum;
}
/// Turns counts into the sums of all before.
fn make_begins(counts: &mut [u32]) -> u32 {
    let mut before = 0;
    for c in counts {
        let count = *c;
        *c = before;
        before += count;
    }
    before
}

// ---- plain table
//
// An entry holds the next row, less 1, in its high 24 bits and the character in the low ones. Whatever the bytes are,
// next() is a permutation, so every index computed here stays in range.

/// Enters bwt[j, end). left[c] is the row, less 1, for the next occurrence of c; its next row is j - less.
unsafe fn enter_shifted(bwt: *const u8, mut j: u32, end: u32, less: u32, left: *mut u32, step: *mut u32) {
    let up = _mm256_slli_epi32::<8>(_mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7));
    let mut at = [0u32; 8];
    while j + 8 <= end {
        let v: u64 = load(bwt.add(j as usize));
        let c = v & 255;
        if v == 0x0101_0101_0101_0101 * c {
            // a run goes to consecutive rows
            let r = *left.add(c as usize);
            *left.add(c as usize) = r + 8;
            let base = _mm256_set1_epi32(((j - less) << 8 | c as u32) as i32);
            store(step.add(r as usize).cast(), _mm256_add_epi32(base, up));
            j += 8;
            continue;
        }
        // The rows of all eight first: a store whose address depends on a counter just read would hold up the reading
        // of the next counter.
        for i in 0..8 {
            let to = left.add((v >> (8 * i) & 255) as usize);
            at[i] = *to;
            *to += 1;
        }
        let c = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(v as i64));
        let next = _mm256_add_epi32(_mm256_set1_epi32(((j - less) << 8) as i32), up);
        let entry: [u32; 8] = core::mem::transmute(_mm256_or_si256(c, next));
        for i in 0..8 {
            *step.add(at[i] as usize) = entry[i];
        }
        j += 8;
    }
    while j < end {
        let c = u32::from(*bwt.add(j as usize));
        let to = left.add(c as usize);
        *step.add(*to as usize) = (j - less) << 8 | c;
        *to += 1;
        j += 1;
    }
}
/// The same for any stretch of the transform.
unsafe fn enter(bwt: *const u8, mut begin: u32, end: u32, text_row: u32, left: *mut u32, step: *mut u32) {
    if begin == 0 {
        // The last character of the text. Nothing follows, and valid data never goes on from here.
        let c = u32::from(*bwt);
        let to = left.add(c as usize);
        *step.add(*to as usize) = c;
        *to += 1;
        begin = 1;
    }
    // The rows after that of the whole text are one off, since the transform leaves out its sentinel.
    enter_shifted(bwt, begin, end.min(text_row + 1), 1, left, step);
    enter_shifted(bwt, begin.max(text_row + 1), end, 0, left, step);
}

trait Table: Copy {
    /// Where to look for a row.
    fn place(row: u32) -> u32;
    /// Returns the character of the row at a place and goes on to the next row.
    unsafe fn follow(self, at: &mut u32) -> u8;
    unsafe fn enter_part(self, parts: &Parts, part: u32, bwt: *const u8);
}

#[derive(Clone, Copy)]
struct PlainTable {
    step: *mut u32,
}
impl Table for PlainTable {
    fn place(row: u32) -> u32 {
        row
    }
    #[inline(always)]
    unsafe fn follow(self, at: &mut u32) -> u8 {
        let e = *self.step.add(*at as usize);
        *at = e >> 8;
        // Waiting for this in the next turn would fill the reorder buffer long before the accesses of the other pieces
        // are under way.
        prefetch(self.step.add(*at as usize));
        e as u8
    }
    unsafe fn enter_part(self, parts: &Parts, part: u32, bwt: *const u8) {
        let (begin, end) = (parts.begin_in_transform(part), parts.begin_in_transform(part + 1));
        enter(bwt, begin, end, parts.text_row, parts.rows.add(part as usize).cast(), self.step);
    }
}

// ---- packed table
//
// Rows with the same character have growing next rows, mostly close to each other. So 30 rows share a line of 64 bytes
// with a common base, and each needs only 16 bits. Rows go by their place in the table, counted in units of 16 bits;
// that saves the walk a division.
//
//   30 x 16 bits   place of the next row, less head >> 7
//   head, 32 bits  character | base << 7, where the base is a multiple of 32
//             or   256 | number << 9: the next rows and characters are in this block of `side`, because the next rows
//             lie too far
//                  apart or the rows have several characters

const LINE_ROWS: u32 = 30;
const LINE_PLACES: u32 = 32;
const PART_ROWS: u32 = 2048 * LINE_ROWS; // all their places agree but for the low 16 bits
const SIDE_FLAG: u32 = 256;

#[inline(always)]
fn place_of(row: u32) -> u32 {
    row + row / LINE_ROWS * 2
}
#[inline(always)]
fn row_of(place: u32) -> u32 {
    place - place / LINE_PLACES * 2
}

#[derive(Clone, Copy)]
struct PackedTable {
    places: *mut u16, // the lines
    side: *mut u32,   // blocks of 32: next row << 8 | character
}
impl PackedTable {
    fn lines(n: u32) -> u32 {
        n.div_ceil(LINE_ROWS)
    }
    /// For one character, the next rows of different lines do not overlap. Hence few of them can span 65504 places or
    /// more; and there are fewer than 256 lines with several characters.
    fn side_blocks(n: u32) -> u32 {
        Self::lines(n).min(256 * (n.div_ceil(PART_ROWS) + 2) + 257)
    }
    fn bytes(n: u32) -> usize {
        Self::lines(n) as usize * 64 + Self::side_blocks(n) as usize * 128
    }
    /// The memory is aligned to 64 bytes.
    unsafe fn at(memory: *mut u8, n: u32) -> Self {
        let places: *mut u16 = memory.cast();
        Self { places, side: places.add(Self::lines(n) as usize * LINE_PLACES as usize).cast() }
    }
}
impl Table for PackedTable {
    fn place(row: u32) -> u32 {
        place_of(row)
    }
    #[inline(always)]
    unsafe fn follow(self, at: &mut u32) -> u8 {
        let head: u32 = load(self.places.add((*at | (LINE_PLACES - 1)) as usize).sub(1).cast());
        let mut next = (head >> 7).wrapping_add(u32::from(*self.places.add(*at as usize)));
        let mut c = head;
        if unlikely(head & SIDE_FLAG != 0) {
            c = *self.side.add((head >> 9) as usize * 32 + (*at % LINE_PLACES) as usize);
            next = place_of(c >> 8);
        }
        *at = next;
        prefetch(self.places.add(next as usize));
        c as u8
    }
    unsafe fn enter_part(self, parts: &Parts, part: u32, bwt: *const u8) {
        let mut left = *parts.rows.add(part as usize);
        let begin = part * PART_ROWS;
        let end = parts.n.min(begin + PART_ROWS);
        if part == 0 {
            // valid data never goes on from here
            let to = &mut left[usize::from(*bwt)];
            *self.places.add(place_of(*to) as usize) = 0;
            *to += 1;
        }
        let left = left.as_mut_ptr();
        enter_places(bwt.add(1), begin, end.min(parts.text_row), begin, left, self.places);
        enter_places(bwt, begin.max(parts.text_row + 1), end, begin, left, self.places);
    }
}

/// Places, from that of the first row of a line, of eight rows beginning with the q-th of the line.
static EIGHT_PLACES: [[u16; 8]; LINE_ROWS as usize] = {
    let mut a = [[0; 8]; LINE_ROWS as usize];
    let mut q = 0;
    while q < LINE_ROWS {
        let mut i = 0;
        while i < 8 {
            a[q as usize][i as usize] = (q + i + if q + i >= LINE_ROWS { 2 } else { 0 }) as u16;
            i += 1;
        }
        q += 1;
    }
    a
};
/// Enters the low bits of the places of next rows [next, end), whose characters are bwt[next, end). left[c] is the row,
/// less 1, for the next occurrence of c.
unsafe fn enter_places(bwt: *const u8, mut next: u32, end: u32, part_begin: u32, left: *mut u32, places: *mut u16) {
    if next >= end {
        return;
    }
    let mut q = (next - part_begin) % LINE_ROWS;
    let mut line = (next - part_begin) / LINE_ROWS * LINE_PLACES;
    let mut at = [0u32; 8];
    while next + 8 <= end {
        let v: u64 = load(bwt.add(next as usize));
        let e = _mm_add_epi16(_mm_set1_epi16(line as i16), load(EIGHT_PLACES.as_ptr().add(q as usize).cast()));
        q += 8;
        if q >= LINE_ROWS {
            q -= LINE_ROWS;
            line += LINE_PLACES;
        }
        next += 8;
        let c = left.add((v & 255) as usize);
        let first = place_of(*c);
        if v == 0x0101_0101_0101_0101 * (v & 255) && first % LINE_PLACES + 8 <= LINE_ROWS {
            // a run
            *c += 8;
            store(places.add(first as usize).cast(), e);
            continue;
        }
        // Equal characters are often close together, and each has to wait for the counter of the one before. So the
        // counters are rows; computing the places does not hold up the next character.
        for i in 0..8 {
            let to = left.add((v >> (8 * i) & 255) as usize);
            at[i] = place_of(*to);
            *to += 1;
        }
        let entry: [u16; 8] = core::mem::transmute(e);
        for i in 0..8 {
            *places.add(at[i] as usize) = entry[i];
        }
    }
    while next < end {
        let to = left.add(usize::from(*bwt.add(next as usize)));
        *places.add(place_of(*to) as usize) = place_of(next - part_begin) as u16;
        *to += 1;
        next += 1;
    }
}

/// Completes lines [line, end), which hold the low bits of the places of the next rows.
unsafe fn pack_lines(parts: &Parts, t: PackedTable, mut line: u32, end: u32, side_used: &AtomicU32) {
    let line_at = |k: u32| t.places.add(k as usize * LINE_PLACES as usize);
    let set_head = |k: u32, head: u32| store(line_at(k).add(LINE_ROWS as usize).cast(), head);
    let low_bits = |row: u32| u32::from(*t.places.add(place_of(row) as usize));
    let take_side_block = |k: u32| {
        let number = side_used.fetch_add(1, Relaxed);
        assert!(!CHECKS || number < PackedTable::side_blocks(parts.n));
        set_head(k, number << 9 | SIDE_FLAG);
        t.side.add(number as usize * 32)
    };
    // The part of the transform that the character of a row comes from tells the high bits.
    let part_of = |row: u32, c: u32| {
        let (mut low, mut high) = (0, parts.count);
        while high - low > 1 {
            let middle = (low + high) / 2;
            if parts.row(middle, c) <= row {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    };
    let ends = |c: u32| parts.row(parts.count, c);
    let mut c = 0;
    while line < end {
        let begin = line * LINE_ROWS;
        while ends(c) <= begin {
            c += 1;
        }
        let pure = end.min(ends(c) / LINE_ROWS); // lines before this one hold nothing but c's
        if line >= pure {
            let to = take_side_block(line);
            line += 1;
            let mut x = c;
            for row in begin..parts.n.min(begin + LINE_ROWS) {
                while ends(x) <= row {
                    x += 1;
                }
                *to.add((row - begin) as usize) = row_of(part_of(row, x) << 16 | low_bits(row)) << 8 | x;
            }
            continue;
        }
        let mut p = part_of(begin, c);
        while line < pure {
            let row = line * LINE_ROWS;
            while parts.row(p + 1, c) <= row {
                p += 1;
            }
            let mut last_part = p;
            while parts.row(last_part + 1, c) < row + LINE_ROWS {
                last_part += 1;
            }
            let at = line_at(line);
            let first = p << 16 | u32::from(*at);
            let last = last_part << 16 | u32::from(*at.add(LINE_ROWS as usize - 1));
            let head = (first.wrapping_sub(c >> 7) & !31) << 7 | c;
            if likely(first >= c >> 7 && last.wrapping_sub(head >> 7) < 65536) {
                let base = _mm256_set1_epi16((head >> 7) as i16);
                for k in [0, 16] {
                    let v: *mut u8 = at.add(k).cast();
                    store(v, _mm256_sub_epi16(load(v), base));
                }
                set_head(line, head);
            } else {
                let to = take_side_block(line);
                let mut q = p;
                for k in 0..LINE_ROWS {
                    while parts.row(q + 1, c) <= row + k {
                        q += 1;
                    }
                    *to.add(k as usize) = row_of(q << 16 | u32::from(*at.add(k as usize))) << 8 | c;
                }
            }
            p = last_part;
            line += 1;
        }
    }
}

// ---- the walk through these tables

/// Decodes bytes [from, to) of W pieces by turns. out[k] is the begin of a piece, at[k] the place it goes on from.
#[inline(always)]
unsafe fn walk<const W: usize, T: Table>(table: T, at: &mut [u32; W], out: &[*mut u8; W], from: usize, to: usize) {
    // The output is far from the caches of this core, so it gets eight bytes at a time. They are read back one round
    // after they were collected: right away, that would have to wait until the last ones have left the store queue.
    let mut bytes = [[[0u8; 8]; W]; 2];
    let mut i = from;
    let mut round = 0;
    let write = |done: &[[u8; 8]; W], i: usize| {
        for k in 0..W {
            store(out[k].add(i - 8), done[k]);
        }
    };
    while i + 8 <= to {
        let now = &mut bytes[round % 2];
        for turn in 0..8 {
            for k in 0..W {
                now[k][turn] = table.follow(&mut at[k]);
            }
        }
        if round != 0 {
            write(&bytes[(round + 1) % 2], i);
        }
        i += 8;
        round += 1;
    }
    if round != 0 {
        write(&bytes[(round + 1) % 2], i);
    }
    while i < to {
        for k in 0..W {
            *out[k].add(i) = table.follow(&mut at[k]);
        }
        i += 1;
    }
}
/// Decodes pieces [first, last), at most W. Every step waits for a cache far away, so a few pieces take as long as many
/// by turns. The first piece fills the gaps: decoding it more than once costs next to nothing.
unsafe fn decode_group<const W: usize, T: Table>(
    table: T, starts: *const u32, pieces: &Pieces, first: usize, last: usize, text: *mut u8,
) {
    let piece = |k: usize| if first + k < last { first + k } else { first };
    let mut at: [u32; W] = core::array::from_fn(|k| T::place(*starts.add(piece(k)) - 1));
    let mut out: [*mut u8; W] = core::array::from_fn(|k| text.add(piece(k) * pieces.size));
    let short_one = last == pieces.count;
    walk(table, &mut at, &out, 0, if short_one { pieces.last } else { pieces.size });
    if short_one && last - first > 1 {
        at[last - 1 - first] = at[0];
        out[last - 1 - first] = out[0];
        walk(table, &mut at, &out, pieces.last, pieces.size);
    }
}
unsafe fn decode_pieces<T: Table>(
    table: T, starts: *const u32, pieces: &Pieces, mut first: usize, last: usize, text: *mut u8,
) {
    while last - first > 16 {
        decode_group::<16, T>(table, starts, pieces, first, first + 16, text);
        first += 16;
    }
    match last - first {
        9.. => decode_group::<16, T>(table, starts, pieces, first, last, text),
        5..=8 => decode_group::<8, T>(table, starts, pieces, first, last, text),
        2..=4 => decode_group::<4, T>(table, starts, pieces, first, last, text),
        _ => decode_group::<1, T>(table, starts, pieces, first, last, text),
    }
}

// ---- table of pairs

const NEXT_MASK: u32 = 0xFF_FFFF; // low 24 bits: next row, less 1; high 8 bits: a character

#[repr(C, align(64))]
struct PairTables {
    rows_before: [u32; 257],   // number of rows (without row 0) starting with a smaller character
    left: [u32; 256],          // row that the next occurrence of a character belongs to
    pair: Lined<[u32; 65536]>, // next free entry for the pair (x, y), at [x << 8 | y]
    first: Lined<[u8; 8192]>,  // first character of row (g << shift) + 1
    shift: u32,
}
#[repr(C, align(64))]
struct Lined<T>(T);

unsafe fn build_pairs(bwt: *const u8, n: u32, primary: u32, t: &mut PairTables, step: *mut u32) {
    let at = |i: u32| u32::from(*bwt.add(i as usize));
    let mut counts = histogram(bytes_of(bwt, 0, n));
    let sum = make_begins(&mut counts);
    t.rows_before[..256].copy_from_slice(&counts);
    t.rows_before[256] = sum;
    for (l, b) in t.left.iter_mut().zip(counts) {
        *l = b + 1;
    }

    // Pair counts: the rows starting with y hold in the last column the characters x that precede it.
    let pairs = &mut t.pair.0;
    pairs.fill(0);
    for y in 0..256 {
        let (begin, end) = (t.rows_before[y] + 1, t.rows_before[y + 1] + 1);
        for r in begin..end.min(primary) {
            pairs[(at(r) as usize) << 8 | y] += 1;
        }
        for r in begin.max(primary + 1)..end {
            pairs[(at(r - 1) as usize) << 8 | y] += 1;
        }
    }
    // Turn them into positions. The last text character x is followed by the sentinel, so its row comes first among
    // those starting with x; nothing is decoded from it but that one character.
    for x in 0..256u32 {
        let mut place = t.rows_before[x as usize];
        if x == at(0) {
            *step.add(place as usize) = 0;
            place += 1;
        }
        for p in &mut pairs[(x << 8) as usize..][..256] {
            let count = *p;
            *p = place;
            place += count;
        }
    }

    // In batches, for the same reason as in enter().
    const BATCH: usize = 128;
    let left = t.left.as_mut_ptr();
    let pairs = pairs.as_mut_ptr();
    let before = |r: u32| at(r - u32::from(r > primary));
    let place = |mut j: u32, end: u32, less: u32| {
        let (mut pair, mut to) = ([0u32; BATCH], [0u32; BATCH]);
        while j < end {
            let count = BATCH.min((end - j) as usize);
            for i in 0..count {
                let y = at(j + i as u32);
                let l = left.add(y as usize);
                let r = *l;
                *l = r + 1;
                // The text begins in row `primary`: no character to the left, no entry.
                pair[i] = if r == primary { u32::MAX } else { before(r) << 8 | y };
            }
            for k in 0..count {
                if unlikely(pair[k] == u32::MAX) {
                    to[k] = n; // spare entry behind the table
                    pair[k] = 0;
                    continue;
                }
                let p = pairs.add(pair[k] as usize);
                to[k] = *p;
                *p += 1;
                prefetch_write(step.add(to[k] as usize));
            }
            for i in 0..count {
                *step.add(to[i] as usize) = pair[i] << 24 | (j + i as u32 - less);
            }
            j += count as u32;
        }
    };
    {
        // the first one is followed by the sentinel; its value is never used by valid data
        let y = at(0);
        let l = left.add(y as usize);
        let r = *l;
        *l = r + 1;
        if r != primary {
            let p = pairs.add((before(r) << 8 | y) as usize);
            *step.add(*p as usize) = y << 24;
            *p += 1;
        }
    }
    place(1, primary, 1);
    place(primary.max(1), n, 0);

    t.shift = 0;
    while (n - 1) >> t.shift >= t.first.0.len() as u32 {
        t.shift += 1;
    }
    let mut x = 0;
    for g in 0..=(n - 1) >> t.shift {
        while g << t.shift >= t.rows_before[x + 1] {
            x += 1;
        }
        t.first.0[g as usize] = x as u8;
    }
}

#[inline(always)]
unsafe fn first_of(t: &PairTables, row: u32) -> u32 {
    let mut x = usize::from(*t.first.0.as_ptr().add((row >> t.shift) as usize));
    while unlikely(row >= *t.rows_before.as_ptr().add(x + 1)) {
        x += 1;
    }
    x as u32
}

/// Decodes `pairs` pairs for each of W pieces by turns.
unsafe fn walk_pairs<const W: usize>(
    t: &PairTables, step: *const u32, rows: *mut u32, out: *mut u8, piece: usize, pairs: usize,
) {
    for i in 0..pairs {
        for k in 0..W {
            let r = *rows.add(k);
            let e = *step.add(r as usize);
            *rows.add(k) = e & NEXT_MASK;
            prefetch(step.add((e & NEXT_MASK) as usize));
            let xy = first_of(t, r) | e >> 24 << 8;
            store(out.add(k * piece + 2 * i), xy as u16);
        }
    }
}
unsafe fn walk_all_pairs(t: &PairTables, step: *const u32, rows: &mut [u32], out: *mut u8, piece: usize, pairs: usize) {
    let mut k = 0;
    while k < rows.len() {
        let (at, to) = (rows.as_mut_ptr().add(k), out.add(k * piece));
        k += match rows.len() - k {
            32.. => {
                walk_pairs::<32>(t, step, at, to, piece, pairs);
                32
            }
            16.. => {
                walk_pairs::<16>(t, step, at, to, piece, pairs);
                16
            }
            4.. => {
                walk_pairs::<4>(t, step, at, to, piece, pairs);
                4
            }
            _ => {
                walk_pairs::<1>(t, step, at, to, piece, pairs);
                1
            }
        };
    }
}
unsafe fn decode_pairs(t: &PairTables, step: *const u32, starts: &[u32], pieces: &Pieces, text: *mut u8) {
    let mut rows = [0u32; MAX_LANES];
    let rows = &mut rows[..pieces.count];
    for (row, start) in rows.iter_mut().zip(starts) {
        *row = start - 1;
    }
    let common = pieces.last / 2;
    walk_all_pairs(t, step, rows, text, pieces.size, common);
    let end = text.add((pieces.count - 1) * pieces.size + pieces.last);
    if pieces.last % 2 != 0 {
        *end.sub(1) = first_of(t, rows[pieces.count - 1]) as u8;
    }
    let others = &mut rows[..pieces.count - 1];
    walk_all_pairs(t, step, others, text.add(2 * common), pieces.size, pieces.size / 2 - common);
}

/// Up to this size one thread is better off with a plain table.
const PLAIN_LIMIT: usize = 3 << 18;

/// Exact inverse. Never reads or writes out of bounds, whatever the input; returns false when the data cannot have come
/// from forward(). Damaged data may also decode to garbage with a true result.
///
/// One thread per block is the way to go for blocks up to about 512 KB. Larger ones need a table that does not fit the
/// caches when every thread has its own: use an `InverseJob` then.
///
/// # Safety
/// bwt[0, n) can be read, with SLACK bytes behind, and text[0, n) written.
pub unsafe fn inverse(bwt: *const u8, n: usize, starts: &[u32], text: *mut u8, ws: &mut Workspace) -> bool {
    if !plausible(n, starts) {
        return false;
    }
    if n == 0 {
        return true;
    }
    let pieces = Pieces::new(n, starts.len());
    if n <= PLAIN_LIMIT {
        let step: *mut u32 = ws.reserve(n * size_of::<u32>()).cast();
        let mut left = histogram(bytes_of(bwt, 0, n as u32));
        make_begins(&mut left);
        enter(bwt, 0, n as u32, starts[0] - 1, left.as_mut_ptr(), step);
        decode_pieces(PlainTable { step }, starts.as_ptr(), &pieces, 0, pieces.count, text);
    } else {
        let memory = ws.reserve(size_of::<PairTables>() + (n + 1) * size_of::<u32>());
        let tables = &mut *memory.cast::<PairTables>();
        let step: *mut u32 = memory.add(size_of::<PairTables>()).cast();
        build_pairs(bwt, n as u32, starts[0], tables, step);
        decode_pairs(tables, step, starts, &pieces, text);
    }
    true
}

// ---- jobs
//
// The work comes in phases, and each of them in small portions that threads take as they come. So a thread held up by
// another program delays the others as little as possible, and nobody waits for one that is not there. Only between two
// phases everybody has to wait for the last portion.

#[repr(align(64))]
struct Counter(AtomicU32);
struct Phase {
    next: Counter,
    done: Counter,
}
impl Phase {
    const fn new() -> Self {
        Self { next: Counter(AtomicU32::new(0)), done: Counter(AtomicU32::new(0)) }
    }
    /// Does portions, of all below `count`, until none is left to begin. Others may still be at theirs. Whoever
    /// completes the last portion calls last().
    fn take(&self, count: u32, work: impl Fn(u32), last: impl Fn()) {
        loop {
            let i = self.next.0.fetch_add(1, Relaxed);
            if i >= count {
                return;
            }
            work(i);
            if self.done.0.fetch_add(1, AcqRel) + 1 == count {
                last();
                tell(&self.done.0, count + 1);
            }
        }
    }
    /// Until all portions and last() are done.
    fn wait(&self, count: u32) {
        wait_until(&self.done.0, |done| done > count);
    }
}

/// Whether a plain table for a block of n characters would be too large for the cache that the threads share. As a rule
/// two blocks are in there, since some threads begin the next one while others complete the last: transform, text and
/// plain table of both take 12 n bytes. Measured with an L3 cache of 32 MB. If more of them share it, or others work
/// there, smaller ones do not fit either: with 8 blocks of 1 MB, packed tables are three times as fast.
fn needs_packing(n: usize, crowded: bool) -> bool {
    if CHECKS {
        return n % 4 != 0; // for small ones, too, so that it gets something to do
    }
    n > if crowded { 1 << 19 } else { 5 << 19 }
}

const LINES_PER_PORTION: u32 = 2048;
const MOST_PARTS: u32 = 64; // of the transform, for plain tables
const LEAST_PART: u32 = 1 << 15;

/// The same by several threads, so that the table of the block (4 n bytes, above 2.5 MB 2.2 n) stays in the L3 cache
/// they share. With all threads busy this is several times faster than a block per thread.
///
/// ```ignore
/// let job = InverseJob::new(bwt, n, starts, text, ws, false);
/// pool.each(16, |_| job.work());
/// let valid = job.finish();
/// ```
///
/// It does not matter when the threads come, or whether they do: nobody waits for one that is not there, and a single
/// one completes the job as well. 256 lanes are good for blocks from 1 MB up.
///
/// In a series of blocks, threads for which one job has nothing left can begin the next one, with a second workspace.
/// That is much faster than waiting for blocks up to 3 MB. Two of 8 MB get in each other's way in a cache of 32 MB:
/// there it is better to do something else until the first one is complete.
pub struct InverseJob<'a> {
    bwt: *const u8,
    starts: *const u32,
    text: *mut u8,
    lanes: usize,
    valid: bool,
    n: u32,
    packed: bool,
    parts: Parts,
    table: *mut u8,
    count: Phase,
    enter: Phase,
    pack: Phase,
    decode: Phase,
    side_used: Counter,
    borrows: PhantomData<&'a mut Workspace>,
}
unsafe impl Send for InverseJob<'_> {}
unsafe impl Sync for InverseJob<'_> {}
impl<'a> InverseJob<'a> {
    /// Takes the memory for the table from `ws`. `crowded`: other threads need the cache as well. A smaller table is
    /// worth its price then, which is a third more work.
    ///
    /// # Safety
    /// As for `inverse()`, as long as this lives.
    pub unsafe fn new(
        bwt: *const u8, n: usize, starts: &'a [u32], text: *mut u8, ws: &'a mut Workspace, crowded: bool,
    ) -> Self {
        let valid = plausible(n, starts);
        let mut job = Self {
            bwt,
            starts: starts.as_ptr(),
            text,
            lanes: starts.len(),
            valid,
            n: 0,
            packed: false,
            parts: Parts { n: 0, size: 1, count: 0, text_row: 0, rows: core::ptr::null_mut() },
            table: core::ptr::null_mut(),
            count: Phase::new(),
            enter: Phase::new(),
            pack: Phase::new(),
            decode: Phase::new(),
            side_used: Counter(AtomicU32::new(0)),
            borrows: PhantomData,
        };
        if valid && n != 0 {
            job.n = n as u32;
            job.packed = needs_packing(n, crowded);
            let size = if job.packed { PART_ROWS } else { (job.n / MOST_PARTS + 1).max(LEAST_PART) };
            job.parts = Parts::new(job.n, size, starts[0]);
            let table = if job.packed { PackedTable::bytes(job.n) } else { n * size_of::<u32>() };
            let memory = ws.reserve(job.parts.bytes() + table);
            job.parts.rows = memory.cast();
            job.table = memory.add(job.parts.bytes());
        }
        job
    }
    /// Bytes that such a job goes through at random: the more of them stay in the cache, the better.
    pub fn memory(n: usize, crowded: bool) -> usize {
        n * 2 + if needs_packing(n, crowded) { PackedTable::bytes(n as u32) } else { n * size_of::<u32>() }
    }
    /// For any number of threads, each at any time. Takes part until there is nothing left to begin; others may still
    /// be at their last portion then.
    pub fn work(&self) {
        if self.n == 0 {
            return;
        }
        unsafe {
            if self.packed {
                let table = PackedTable::at(self.table, self.n);
                self.enter_all(table);
                let lines = PackedTable::lines(self.n);
                let portions = lines.div_ceil(LINES_PER_PORTION);
                let portion = |i: u32| {
                    let first = i * LINES_PER_PORTION;
                    pack_lines(&self.parts, table, first, lines.min(first + LINES_PER_PORTION), &self.side_used.0);
                };
                self.pack.take(portions, portion, || ());
                self.pack.wait(portions);
                self.decode_all(table);
            } else {
                let table = PlainTable { step: self.table.cast() };
                self.enter_all(table);
                self.decode_all(table);
            }
        }
    }
    unsafe fn enter_all<T: Table>(&self, table: T) {
        let parts = &self.parts;
        self.count.take(parts.count, |p| count_part(parts, self.bwt, p), || add_up(parts));
        self.count.wait(parts.count);
        self.enter.take(parts.count, |p| table.enter_part(parts, p, self.bwt), || ());
        self.enter.wait(parts.count);
    }
    unsafe fn decode_all<T: Table>(&self, table: T) {
        let pieces = Pieces::new(self.n as usize, self.lanes);
        // Something for everybody if there are few pieces, else as many at a time as are useful.
        let together = if pieces.count > 128 { 16 } else { 8 };
        let some = |i: u32| {
            let first = i as usize * together;
            let last = pieces.count.min(first + together);
            decode_pieces(table, self.starts, &pieces, first, last, self.text);
        };
        self.decode.take(pieces.count.div_ceil(together) as u32, some, || ());
    }
    /// For one thread, when all calls of `work()` have returned: the block is complete then, and the workspace free for
    /// another one. Returns false like `inverse()`.
    pub fn finish(self) -> bool {
        self.work(); // in case that nobody has come
        self.valid
    }
}
