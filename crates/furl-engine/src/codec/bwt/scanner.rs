//! The two scans that place all suffixes, given the sorted B* suffixes. One thread does this for a block. Part of
//! two_stage.rs.
use core::arch::x86_64::*;
use core::sync::atomic::Ordering::Relaxed;

use super::block::*;
use super::codes::Codes;
use super::prefetch;
use super::word_sort::WORD_BASE;
use super::worker::{Bucket, Sink, Worker, position_of};
use crate::base::{likely, load, store, unlikely};

#[derive(Clone, Copy)]
#[repr(C)]
struct Queue {
    tail: *mut u32,
    step: usize, // 4, or 0 once the character is done: entries are then written to nowhere
}

#[repr(C, align(4096))]
pub struct ScanState {
    /// Queue tails when the scan was done with a first character, [first character][queue].
    pub tails_b: [[u32; 256]; 256],
    tails_a: [[u32; 256]; 256],
    /// Upwards: the line that `row` is in; downwards: that of `row` - 1 is the second one.
    row_line: Lines,
    queue: [Queue; 256],
    nowhere: [u32; 16],
    head: [*mut u32; 256],
    stack_base: [*mut u32; 256],
    rows_b: [u32; 256],
}
#[repr(C, align(64))]
struct Lines([u8; 128]);

// Sorted B* suffixes that another thread has prepared: a value for each, from the largest suffix to the smallest.
//   bits 0-39:   as in a record: the character to the left and the queue entry for the suffix one further left
//   bits 40-55:  the first two characters of the suffix
//   START:       the suffix begins a piece; bits 0-23 are its position
pub const START: u64 = 1 << 56;
pub const ENTRY_MASK: u64 = (1 << 40) - 1;
pub const CHUNK_VALUES: u32 = (CHUNK / size_of::<u64>()) as u32;

/// Where the largest B* suffix left stands in the order.
trait Place: Copy {
    fn reaches(self, codes: &Codes, c: u32) -> bool;
    fn is_due(self, due: u64, due_two: u32) -> bool;
}
/// By its key.
#[derive(Clone, Copy)]
struct Key(u64);
impl Place for Key {
    fn reaches(self, codes: &Codes, c: u32) -> bool {
        self.0 >= codes.lowest_key(c)
    }
    fn is_due(self, due: u64, _: u32) -> bool {
        self.0 >= due
    }
}
/// By its first two characters.
#[derive(Clone, Copy)]
struct Two(u32);
impl Place for Two {
    fn reaches(self, _: &Codes, c: u32) -> bool {
        self.0 >= c << 8
    }
    fn is_due(self, _: u64, due_two: u32) -> bool {
        self.0 >= due_two
    }
}

pub struct Scanner<'a> {
    b: &'a Block,
    text: *const u8,
    rows: *mut u8,
    links: *const u32, // entries of long chains
    codes: &'a Codes,
    w: &'a Worker<'a>,
    s: *mut ScanState,
    next: *mut u32,

    scanning_a: bool,
    c: u32, // first character of the suffixes being placed
    row: *mut u8,
    first_row: *mut u8,
    after_primary: usize, // 1 when the rows being placed come after that of the whole text
    due: u64,
    due_two: u32, // the same as the first two characters of a suffix
    turn: usize,
    seen_count: usize,
    seen: [u8; 256], // characters with type B suffixes, as the first scan comes across them
}

#[inline(always)]
fn at_chunk_end(p: *const u32) -> bool {
    p as usize & (CHUNK - 1) == 0
}
#[inline(always)]
unsafe fn flags(v: __m256i) -> u32 {
    _mm256_movemask_ps(_mm256_castsi256_ps(v)) as u32
}
#[inline(always)]
unsafe fn backwards(v: __m256i) -> __m256i {
    _mm256_permutevar8x32_epi32(v, _mm256_setr_epi32(7, 6, 5, 4, 3, 2, 1, 0))
}

impl<'a> Scanner<'a> {
    pub fn new(b: &'a Block, tables: &'a Tables, w: &'a Worker<'a>, s: *mut ScanState) -> Self {
        Self {
            b,
            text: b.text,
            rows: b.rows,
            links: b.links,
            codes: &tables.codes,
            w,
            s,
            next: b.next,
            scanning_a: false,
            c: 0,
            row: core::ptr::null_mut(),
            first_row: core::ptr::null_mut(),
            after_primary: 0,
            due: 0,
            due_two: 0,
            turn: 0,
            seen_count: 0,
            seen: [0; 256],
        }
    }
    #[inline(always)]
    unsafe fn queue(&self, c: u32) -> *mut Queue {
        (&raw mut (*self.s).queue).cast::<Queue>().add(c as usize)
    }
    #[inline(always)]
    unsafe fn head(&self, c: u32) -> *mut *mut u32 {
        (&raw mut (*self.s).head).cast::<*mut u32>().add(c as usize)
    }

    // ---- scan for type B, from the largest suffix to the smallest
    //
    // Among suffixes that start with the same two characters, B* suffixes are smaller than other type B ones. The
    // latter have been queued, for a given first character in the right order already: from large to small second
    // characters. So the rows of a first character are filled by turns from its queue and from the sorted B* suffixes.

    pub unsafe fn begin_b(&mut self) {
        self.scanning_a = false;
        for c in 0..256 {
            let tail = self.new_queue_chunk(NONE);
            *self.queue(c) = Queue { tail, step: 4 };
            *self.head(c) = tail;
        }
        self.c = 255;
        self.turn = 0;
        self.seen_count = 0;
        self.set_due();
        self.begin_rows(self.b.n + 1);
    }
    /// Places a bucket that another thread has sorted. Frees its chunks.
    pub unsafe fn place_ready(&mut self, mut c: u32, mut count: u32) {
        let two = |v: *const u64| (*v >> 40) as u32 & 0xFFFF;
        while count != 0 {
            let mut v: *const u64 = self.b.chunk(c).cast();
            let following = *self.next.add(c as usize);
            let mut here = count.min(CHUNK_VALUES) as usize;
            count -= here as u32;
            if count != 0 {
                for i in 0..8 {
                    prefetch(self.b.chunk(following).add(64 * i));
                }
            }
            while here != 0 {
                if two(v) < self.due_two {
                    self.next_turn(Some(Two(two(v))));
                    continue;
                }
                let mut now = here;
                if two(v.add(here - 1)) < self.due_two {
                    now = 1;
                    while two(v.add(now)) >= self.due_two {
                        now += 1;
                    }
                }
                self.place_values(v, now);
                v = v.add(now);
                here -= now;
            }
            self.w.give_chunk(c);
            c = following;
        }
    }
    pub unsafe fn end_b(&mut self) {
        while self.next_turn(None::<Key>) {}
    }

    // ---- scan for type A, from the smallest suffix to the largest
    //
    // Among suffixes that start with the same two characters, those whose right neighbour is of type A come first. They
    // were queued by this scan, the others lie on the stack that the first scan has filled.

    pub unsafe fn scan_a(&mut self) {
        self.scanning_a = true;
        let mut stack = [core::ptr::null_mut::<u32>(); 256];
        for c in 0..256 {
            stack[c as usize] = (*self.queue(c)).tail;
            let tail = self.new_queue_chunk(NONE);
            *self.head(c) = tail;
            (*self.queue(c)).tail = tail;
        }
        #[derive(Clone, Copy)]
        struct Done {
            c: usize,
            a: bool, // which types there were
            b: bool,
        }
        let mut done = [Done { c: 0, a: false, b: false }; 256];
        let mut done_count = 0;
        // The last suffix follows from the sentinel and precedes all others with the same first character.
        let last = u32::from(*self.text.add(self.b.n as usize - 1));
        *self.rows = last as u8;
        self.push(last, self.b.sentinel.load(Relaxed));
        let after_last = (*self.queue(last)).tail;
        let (tails_a, tails_b) = (&raw mut (*self.s).tails_a, &raw const (*self.s).tails_b);
        for c in 0..256u32 {
            self.c = c;
            let i = c as usize;
            self.begin_rows(self.b.rows_before[i].load(Relaxed));
            let begin = self.row;
            let base = (*self.s).stack_base[i];
            if c == last {
                self.drain::<true>(after_last);
            }
            for k in 0..done_count {
                let Done { c: before, a, b } = done[k];
                if a {
                    self.drain::<true>(self.at_offset((*tails_a)[before][i]));
                }
                if b && stack[i] != base {
                    // Down to where the stack was when the first scan was done with the next higher character.
                    let above = done[k + 1..done_count].iter().find(|x| x.b);
                    let end = above.map_or(base, |x| self.at_offset((*tails_b)[x.c][i]));
                    stack[i] = self.pop(stack[i], end);
                }
            }
            while *self.head(c) != (*self.queue(c)).tail {
                self.drain::<true>((*self.queue(c)).tail);
            }
            self.w.give_chunk(self.b.chunk_of(*self.head(c)));
            self.w.give_chunk(self.b.chunk_of(stack[i]));
            *self.queue(c) = Queue { tail: (&raw mut (*self.s).nowhere).cast::<u32>().add(1), step: 0 };
            self.end_rows::<true>();
            let has_a = self.row != begin;
            if has_a {
                for k in c + 1..256 {
                    (*tails_a)[i][k as usize] = self.offset((*self.queue(k)).tail);
                }
            }
            let has_b = (*self.s).rows_b[i] != 0;
            if has_a || has_b {
                done[done_count] = Done { c: i, a: has_a, b: has_b };
                done_count += 1;
            }
        }
        _mm_sfence();
    }

    // ---- queues

    #[inline(always)]
    unsafe fn offset(&self, p: *const u32) -> u32 {
        p.offset_from(self.b.arena.cast::<u32>()) as u32
    }
    #[inline(always)]
    unsafe fn at_offset(&self, o: u32) -> *mut u32 {
        self.b.arena.cast::<u32>().add(o as usize)
    }
    /// The first word of a queue chunk stays unused, so that a tail never points to a chunk's very start.
    unsafe fn new_queue_chunk(&self, link: u32) -> *mut u32 {
        let c = self.w.take_chunk();
        *self.next.add(c as usize) = link;
        self.b.chunk(c).cast::<u32>().add(1)
    }
    /// In the scan for type B, characters above the current one have a stack instead: what is placed there is of type A
    /// and read backwards by the other scan.
    #[cold]
    #[inline(never)]
    unsafe fn grow(&self, c: u32) {
        let q = self.queue(c);
        let full = self.b.chunk_of((*q).tail.sub(1));
        let p = self.new_queue_chunk(full);
        if self.scanning_a || c <= self.c {
            *self.next.add(full as usize) = self.b.chunk_of(p);
        }
        (*q).tail = p;
    }
    /// The place for the next entry of a queue.
    #[inline(always)]
    unsafe fn place_in(&self, c: u32) -> *mut u32 {
        let q = self.queue(c);
        let p = (*q).tail;
        (*q).tail = p.byte_add((*q).step);
        if unlikely(at_chunk_end((*q).tail)) {
            self.grow(c);
        }
        p
    }
    #[inline(always)]
    unsafe fn push(&self, c: u32, entry: u32) {
        let q = self.queue(c);
        *(*q).tail = entry;
        self.place_in(c);
    }
    /// Eight at once: all places first, then the entries. A store whose address depends on a tail just read would hold
    /// up the reading of the next tail, which might be the same one.
    #[inline(always)]
    unsafe fn push8(&self, character: impl Fn(usize) -> u32, entry: impl Fn(usize) -> u32) {
        let mut place = [core::ptr::null_mut::<u32>(); 8];
        for i in 0..8 {
            place[i] = self.place_in(character(i));
        }
        for i in 0..8 {
            *place[i] = entry(i);
        }
    }
    /// Runs: when all eight entries go to the queue of c and its chunk has room, a single store does it.
    #[inline(always)]
    unsafe fn push_run<const BACKWARDS: bool>(&self, entries: __m256i, c: u32) -> bool {
        let differ = _mm256_xor_si256(entries, _mm256_set1_epi32(c as i32));
        if _mm256_testz_si256(differ, _mm256_set1_epi32(255)) == 0 {
            return false;
        }
        let q = self.queue(c);
        if (*q).step == 0 {
            return true;
        }
        if (*q).tail as usize & (CHUNK - 1) >= CHUNK - 32 {
            return false;
        }
        let mut entries = _mm256_srli_epi32::<8>(entries);
        if BACKWARDS {
            entries = backwards(entries);
        }
        store((*q).tail.cast(), entries);
        (*q).tail = (*q).tail.add(8);
        true
    }

    // ---- rows
    //
    // They are written in long sequences, upwards or downwards, and collected in a line of 64 bytes, which goes to
    // memory with streaming stores: normal ones would first read what was there. The row of the whole text, whose last
    // column holds the sentinel, is left out. So all rows after it are written one place lower, from the start.

    #[inline(always)]
    unsafe fn line(&self) -> *mut u8 {
        (&raw mut (*self.s).row_line).cast()
    }
    unsafe fn begin_rows(&mut self, row: u32) {
        let first = u32::from(*self.text);
        self.after_primary = usize::from(self.c > first || (self.c == first && !self.scanning_a));
        self.row = self.rows.wrapping_add(row as usize).wrapping_sub(self.after_primary);
        self.first_row = self.row;
    }
    unsafe fn end_rows<const UP: bool>(&mut self) {
        let i = self.row as usize & 63;
        if i == 0 {
            return;
        }
        let line = self.row.wrapping_sub(i);
        if UP {
            let from = line.max(self.first_row);
            let skip = from as usize - line as usize;
            core::ptr::copy_nonoverlapping(self.line().add(skip), from, self.row as usize - from as usize);
        } else {
            let end = line.wrapping_add(64).min(self.first_row);
            core::ptr::copy_nonoverlapping(self.line().add(64 + i), self.row, end as usize - self.row as usize);
        }
    }
    #[inline(always)]
    unsafe fn finish_line<const UP: bool>(&self, line: *mut u8) {
        let from = self.line().add(if UP { 0 } else { 64 });
        let whole = if UP { line >= self.first_row } else { line.wrapping_add(64) <= self.first_row };
        if likely(whole) {
            _mm256_stream_si256(line.cast(), load(from));
            _mm256_stream_si256(line.add(32).cast(), load(from.add(32)));
        } else if UP {
            let skip = self.first_row as usize - line as usize;
            core::ptr::copy_nonoverlapping(from.add(skip), self.first_row, 64 - skip);
        } else {
            core::ptr::copy_nonoverlapping(from, line, self.first_row as usize - line as usize);
        }
    }
    #[inline(always)]
    unsafe fn set_row<const UP: bool>(&mut self, c: u32) {
        if UP {
            let i = self.row as usize & 63;
            *self.line().add(i) = c as u8;
            self.row = self.row.wrapping_add(1);
            if i == 63 {
                self.finish_line::<true>(self.row.wrapping_sub(64));
            }
        } else {
            self.row = self.row.wrapping_sub(1);
            let i = self.row as usize & 63;
            *self.line().add(64 + i) = c as u8;
            if i == 0 {
                self.finish_line::<false>(self.row);
            }
        }
    }
    /// Eight rows, in the order in which they lie in memory.
    #[inline(always)]
    unsafe fn set_rows<const UP: bool>(&mut self, rows: u64) {
        let line = self.line();
        if UP {
            let i = self.row as usize & 63;
            store(line.add(i), rows);
            self.row = self.row.wrapping_add(8);
            if i >= 56 {
                self.finish_line::<true>(self.row.wrapping_sub(8 + i));
                store(line, load::<u64>(line.add(64)));
            }
        } else {
            let i = (self.row as usize).wrapping_sub(1) & 63;
            store(line.add(64 + i - 7), rows);
            self.row = self.row.wrapping_sub(8);
            if i <= 7 {
                self.finish_line::<false>(self.row.wrapping_add(7 - i));
                store(line.add(120), load::<u64>(line.add(56)));
            }
        }
    }
    /// Notes the row of the suffix to be placed next.
    unsafe fn note_start(&self, piece: u32) {
        let row = if self.scanning_a { self.row } else { self.row.wrapping_sub(1) };
        let number = (row as usize).wrapping_sub(self.rows as usize).wrapping_add(self.after_primary);
        *self.b.starts.add(piece as usize) = number as u32;
    }

    // ---- entries

    #[inline(always)]
    unsafe fn link(&self, i: u32) -> u32 {
        *self.links.add((i & (MAX_LINKS - 1)) as usize)
    }
    /// Handles one entry: the suffix gets the next row, its left neighbour goes to the queue it belongs to.
    #[inline(always)]
    unsafe fn place<const UP: bool>(&mut self, entry: u32) {
        if unlikely(entry >= POSITION) {
            return if entry >= RUN { self.place_run::<UP>(entry) } else { self.place_position::<UP>(entry) };
        }
        self.set_row::<UP>(entry);
        self.push(entry & 255, if entry & FLAG != 0 { self.link(entry >> 8) } else { entry >> 8 });
    }
    #[inline(never)]
    unsafe fn place_run<const UP: bool>(&mut self, entry: u32) {
        self.set_row::<UP>(self.c);
        let left = if entry >> RUN_SHIFT & LONGEST_RUN > 1 {
            entry - (1 << RUN_SHIFT)
        } else if entry & THEN_LIST != 0 {
            self.link(entry)
        } else {
            entry & 0xFF_FFFF
        };
        self.push(self.c, left);
    }
    #[inline(never)]
    unsafe fn place_position<const UP: bool>(&mut self, entry: u32) {
        let position = entry & POSITION_MASK;
        if let Some(k) = self.b.pieces.at(position) {
            self.note_start(k);
        }
        if position == 0 {
            // the row that is left out
            self.after_primary = usize::from(UP);
            return;
        }
        let c = u32::from(*self.text.add(position as usize - 1));
        self.set_row::<UP>(c);
        self.push(c, entry - 1);
    }

    /// Eight suffixes in the middle of runs: all entries stay in this queue. False if they are not all of this kind.
    #[inline(always)]
    unsafe fn place_runs<const UP: bool, const BACKWARDS: bool>(&mut self, entries: __m256i) -> bool {
        // Without the marks: 2 << RUN_SHIFT or more if the run goes on, and less than 1 << 28 only for this kind.
        let rest = _mm256_andnot_si256(
            _mm256_set1_epi32(THEN_LIST as i32),
            _mm256_xor_si256(entries, _mm256_set1_epi32(RUN as i32)),
        );
        let within = _mm256_min_epu32(
            _mm256_max_epu32(rest, _mm256_set1_epi32(2 << RUN_SHIFT)),
            _mm256_set1_epi32((1 << 28) - 1),
        );
        if _mm256_movemask_epi8(_mm256_cmpeq_epi32(rest, within)) != -1 {
            return false;
        }
        let q = self.queue(self.c);
        if (*q).tail as usize & (CHUNK - 1) >= CHUNK - 32 {
            return false;
        }
        let mut entries = _mm256_sub_epi32(entries, _mm256_set1_epi32(1 << RUN_SHIFT));
        if BACKWARDS {
            entries = backwards(entries);
        }
        store((*q).tail.cast(), entries);
        (*q).tail = (*q).tail.add(8);
        self.set_rows::<UP>(0x0101_0101_0101_0101 * u64::from(self.c));
        true
    }

    /// Handles the entries q[0, count) in this order, or q[-1], q[-2], ... if BACKWARDS.
    unsafe fn place_all<const UP: bool, const BACKWARDS: bool>(&mut self, mut q: *const u32, mut count: usize) {
        const X: i8 = -1;
        let pick = if UP != BACKWARDS {
            _mm256_setr_epi8(
                0, 4, 8, 12, X, X, X, X, X, X, X, X, X, X, X, X, X, X, X, X, 0, 4, 8, 12, X, X, X, X, X, X, X, X,
            )
        } else {
            _mm256_setr_epi8(
                X, X, X, X, 12, 8, 4, 0, X, X, X, X, X, X, X, X, 12, 8, 4, 0, X, X, X, X, X, X, X, X, X, X, X, X,
            )
        };
        while count >= 8 {
            let v = if BACKWARDS { q.sub(8) } else { q };
            q = if BACKWARDS { v } else { q.add(8) };
            count -= 8;
            if count >= 32 {
                let later = if BACKWARDS { v.wrapping_sub(24) } else { v.wrapping_add(24) };
                let mut m = flags(load(later.cast()));
                while unlikely(m != 0) {
                    let e = *later.add(m.trailing_zeros() as usize);
                    m &= m - 1;
                    if e < POSITION {
                        prefetch(self.links.add((e >> 8 & (MAX_LINKS - 1)) as usize));
                    } else if e < RUN {
                        prefetch(self.text.add((e & POSITION_MASK) as usize));
                    } else if e & (THEN_LIST | LONGEST_RUN << RUN_SHIFT) == THEN_LIST | 1 << RUN_SHIFT {
                        prefetch(self.links.add((e & (MAX_LINKS - 1)) as usize));
                    }
                }
            }
            let entries: __m256i = load(v.cast());
            let flagged = flags(entries);
            if unlikely(flagged != 0 && flags(_mm256_slli_epi32::<1>(entries)) & flagged != 0) {
                if self.place_runs::<UP, BACKWARDS>(entries) {
                    continue;
                }
                for i in 0..8 {
                    self.place::<UP>(*v.add(if BACKWARDS { 7 - i } else { i }));
                }
                continue;
            }
            // All rows with one store: single bytes between other stores are slow on Zen.
            let bytes = _mm256_shuffle_epi8(entries, pick);
            let rows = _mm_or_si128(_mm256_castsi256_si128(bytes), _mm256_extracti128_si256::<1>(bytes));
            self.set_rows::<UP>(_mm_cvtsi128_si64(rows) as u64);

            let turned = |i: usize| if BACKWARDS { 7 - i } else { i };
            let character = |i: usize| *v.add(turned(i)) & 255;
            if likely(flagged == 0) {
                if !self.push_run::<BACKWARDS>(entries, *v & 255) {
                    self.push8(character, |i| *v.add(turned(i)) >> 8);
                }
            } else {
                let mut rest: [u32; 8] = core::mem::transmute(_mm256_srli_epi32::<8>(entries));
                let mut m = flagged;
                while m != 0 {
                    let r = rest.get_unchecked_mut(m.trailing_zeros() as usize);
                    *r = self.link(*r);
                    m &= m - 1;
                }
                self.push8(character, |i| *rest.get_unchecked(turned(i)));
            }
        }
        while count != 0 {
            if BACKWARDS {
                q = q.sub(1);
                self.place::<UP>(*q);
            } else {
                self.place::<UP>(*q);
                q = q.add(1);
            }
            count -= 1;
        }
    }

    /// Handles the queue of the current character up to `end`, and frees its chunks.
    unsafe fn drain<const UP: bool>(&mut self, end: *mut u32) {
        let head = self.head(self.c);
        let mut q = *head;
        while q != end {
            if at_chunk_end(q) {
                let done = self.b.chunk_of(q.sub(1));
                q = self.b.chunk(*self.next.add(done as usize)).cast::<u32>().add(1);
                self.w.give_chunk(done);
                continue;
            }
            let mut stop = ((q as usize | (CHUNK - 1)) + 1) as *mut u32;
            if end > q && end < stop {
                stop = end;
            } else {
                let following = self.b.chunk(*self.next.add(self.b.chunk_of(q) as usize));
                for i in 0..16 {
                    prefetch(following.wrapping_add(64 * i));
                }
            }
            self.place_all::<UP, false>(q, stop.offset_from(q) as usize);
            q = stop;
        }
        *head = q;
    }
    /// Handles the stack `q` of the current character down to `end`, and returns where it is now.
    unsafe fn pop(&mut self, mut q: *mut u32, end: *mut u32) -> *mut u32 {
        while q != end {
            let base = ((q as usize - 1) & !(CHUNK - 1)) as *mut u32;
            if q == base.add(1) {
                let done = self.b.chunk_of(base);
                q = self.b.chunk(*self.next.add(done as usize)).cast::<u32>().add(CHUNK_WORDS);
                self.w.give_chunk(done);
                for i in 1..=16 {
                    prefetch(q.cast::<u8>().sub(64 * i));
                }
                continue;
            }
            let stop = if end < q && end > base { end } else { base.add(1) };
            self.place_all::<true, true>(q, q.offset_from(stop) as usize);
            q = stop;
        }
        q
    }

    // ---- parts of the scan for type B

    fn set_due(&mut self) {
        if self.turn < self.seen_count {
            let second = u32::from(self.seen[self.turn]);
            self.due = self.codes.highest_key_of(self.c, second).wrapping_add(1);
            self.due_two = (self.c << 8 | second) + 1;
        } else {
            self.due = self.codes.lowest_key(self.c);
            self.due_two = self.c << 8;
        }
    }

    /// B* suffixes from `due` up can be placed. Before smaller ones, more of the queue is due: this handles that and
    /// lowers `due`. `largest`: where the largest B* suffix left stands, if there are any. Moves on to the next first
    /// character when the current one has nothing left; false after the last.
    unsafe fn next_turn(&mut self, largest: Option<impl Place>) -> bool {
        loop {
            let c = self.c;
            if largest.is_some_and(|x| x.reaches(self.codes, c)) {
                let seen = usize::from(self.seen[self.turn]);
                self.turn += 1;
                self.drain::<false>(self.at_offset((*self.s).tails_b[seen][c as usize]));
                self.set_due();
                return true;
            }
            // Only queued suffixes are left. They keep feeding their own queue while the character repeats.
            while *self.head(c) != (*self.queue(c)).tail {
                self.drain::<false>((*self.queue(c)).tail);
            }
            self.end_rows::<false>();
            let rows = self.first_row as usize - self.row as usize;
            (*self.s).rows_b[c as usize] = rows as u32;
            // From now on, what is placed here is of type A.
            self.w.give_chunk(self.b.chunk_of(*self.head(c)));
            let tail = self.new_queue_chunk(NONE);
            (*self.queue(c)).tail = tail;
            (*self.s).stack_base[c as usize] = tail;
            if rows != 0 {
                for k in 0..256 {
                    (*self.s).tails_b[c as usize][k as usize] = self.offset((*self.queue(k)).tail);
                }
                self.seen[self.seen_count] = c as u8;
                self.seen_count += 1;
            }
            if c == 0 {
                return false;
            }
            self.c = c - 1;
            self.begin_rows(self.b.rows_before[c as usize].load(Relaxed));
            self.turn = 0;
            self.set_due();
            if largest.is_some_and(|x| x.is_due(self.due, self.due_two)) {
                return true;
            }
        }
    }

    /// Moves the scan on until the last one of sorted B* suffixes can be placed. Returns the first one that can.
    unsafe fn make_due(&mut self, words: *const u64, count: usize, bucket: &Bucket) -> usize {
        let common = bucket.common;
        loop {
            if bucket.same_start {
                if bucket.key >= self.due {
                    return 0;
                }
                self.next_turn(Some(Key(bucket.key)));
                continue;
            }
            // Compare `due` with the keys in the form that the words have.
            let top = |x: u64| if common != 0 { x >> (64 - common) } else { 0 };
            let (shared, due_shared) = (top(bucket.key), top(self.due));
            let due_word = WORD_BASE | (self.due << common >> 3 & !INDEX_MASK);
            let last = *words.add(count - 1);
            if due_shared > shared || (due_shared == shared && last < due_word) {
                let rest = ((last & !INDEX_MASK) - WORD_BASE) << 3 >> common;
                let key = if common != 0 { shared << (64 - common) } else { 0 } | rest;
                self.next_turn(Some(Key(key)));
                continue;
            }
            if due_shared < shared || *words >= due_word {
                return 0;
            }
            let mut stop = count - 1;
            while *words.add(stop - 1) >= due_word {
                stop -= 1;
            }
            return stop;
        }
    }

    /// Places sorted B* suffixes, words[0, count), from the last to the first.
    unsafe fn place_sorted(&mut self, words: *const u64, mut count: usize, bucket: &Bucket, values: *const u64) {
        let value = |p: *const u64| *values.add((*p & INDEX_MASK) as usize);
        while count != 0 {
            let stop = self.make_due(words, count, bucket);
            let mut p = words.add(count);
            let end = words.add(stop);
            while p.offset_from(end) >= 8 {
                let v: [u64; 8] = core::array::from_fn(|i| value(p.sub(1 + i)));
                let rows = v.iter().fold(0, |rows, v| rows << 8 | (v & 255));
                self.push8(|i| v[i] as u32 & 255, |i| (v[i] >> 8) as u32);
                self.set_rows::<false>(rows);
                p = p.sub(8);
            }
            while p != end {
                p = p.sub(1);
                let v = value(p);
                self.set_row::<false>(v as u32 & 255);
                self.push(v as u32 & 255, (v >> 8) as u32);
            }
            count = stop;
        }
    }
    /// Places B* suffixes prepared by another thread, all of them due.
    unsafe fn place_values(&mut self, mut v: *const u64, mut count: usize) {
        while count >= 8 {
            if unlikely((0..8).fold(0, |all, i| all | *v.add(i)) & START != 0) {
                for i in 0..8 {
                    self.place_value(*v.add(i));
                }
            } else {
                let rows = (0..8).fold(0, |rows, i| rows << 8 | (*v.add(i) & 255));
                self.push8(|i| *v.add(i) as u32 & 255, |i| (*v.add(i) >> 8) as u32);
                self.set_rows::<false>(rows);
            }
            count -= 8;
            v = v.add(8);
        }
        for i in 0..count {
            self.place_value(*v.add(i));
        }
    }
    unsafe fn place_value(&mut self, v: u64) {
        let (mut c, mut entry) = (v as u32 & 255, (v >> 8) as u32);
        if v & START != 0 {
            let position = v as u32 & POSITION_MASK;
            self.note_start(position / self.b.piece);
            if position == 0 {
                self.after_primary = 0; // the row that is left out
                return;
            }
            c = u32::from(*self.text.add(position as usize - 1));
            entry = POSITION | (position - 1);
        }
        self.set_row::<false>(c);
        self.push(c, entry);
    }
}

/// Places a part of a bucket that this thread has sorted. The parts must come from the largest to the smallest.
impl Sink for Scanner<'_> {
    unsafe fn take(&mut self, words: *const u64, count: u32, bucket: &Bucket, values: *const u64) {
        let mut count = count as usize;
        if bucket.has_start {
            for i in (0..count).rev() {
                let position = position_of(*values.add((*words.add(i) & INDEX_MASK) as usize));
                let Some(piece) = self.b.pieces.at(position) else { continue };
                self.place_sorted(words.add(i + 1), count - i - 1, bucket, values);
                self.make_due(words.add(i), 1, bucket);
                self.note_start(piece);
                if piece != 0 {
                    self.place_sorted(words.add(i), 1, bucket, values);
                } else {
                    self.after_primary = 0; // the row that is left out
                }
                count = i;
            }
        }
        self.place_sorted(words, count, bucket, values);
    }
}
