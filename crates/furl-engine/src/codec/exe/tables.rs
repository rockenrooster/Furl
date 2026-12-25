//! Models for the tables that linkers write into PE files: the exception table (.pdata), sorted lists of code addresses
//! (control flow guard), base relocations. They describe code from one end to the other, so all their addresses go up,
//! and a table is coded as steps from one entry to the next. The main stream gets nothing.
//!
//! Any bytes can be coded, though only real tables get smaller. Written once over the port, like the models in
//! `fields`.
use core::marker::PhantomData;

use super::bits::*;
use super::coder::*;
use super::fields::{Guesses, RecentValues, TRUSTS, trust_context};
use crate::base::{load, store};

/// The place in a block that a table is read from or written to.
struct TableBytes<C> {
    at: *mut u8,
    left: usize,
    of: PhantomData<C>,
}
impl<C: Cursor> TableBytes<C> {
    fn new(at: *mut u8, size: usize) -> Self {
        Self { at, left: size, of: PhantomData }
    }
    /// The next value: known to the encoder, 0 in the decoder until `put()` writes it.
    #[inline(always)]
    unsafe fn peek<T: Copy + Default>(&self, offset: usize) -> T {
        if C::DECODE { T::default() } else { load(self.at.add(offset)) }
    }
    #[inline(always)]
    unsafe fn put<T: Copy>(&mut self, value: T) {
        if C::DECODE {
            store(self.at, value);
        }
        self.at = self.at.add(size_of::<T>());
        self.left -= size_of::<T>();
    }
    /// All that is left.
    unsafe fn raw(&mut self, io: &mut C) {
        while self.left != 0 {
            let v = io.raw(self.peek::<u8>(0) as u32, 8);
            self.put(v as u8);
        }
    }
}

/// Up to 32 bits that are not worth modelling.
fn raw_bits(io: &mut impl Cursor, value: u32, mut n: u32) -> u32 {
    let mut v = 0;
    while n > 15 {
        v = v << 15 | io.raw(value >> (n - 15) & 0x7fff, 15);
        n -= 15;
    }
    if n != 0 { v << n | io.raw(value & ((1 << n) - 1), n) } else { v }
}

/// Any 32-bit number: its width, for which there is `code_width`, the three bits below the leading one, the rest as it
/// is.
#[inline(always)]
fn code_number<C: Cursor>(
    io: &mut C, code_width: impl FnOnce(&mut C, u32) -> u32, tops: &mut impl Set, value: u32,
) -> u32 {
    let symbol = code_width(io, bit_width(value).min(15));
    let width = if symbol < 15 { symbol } else { 15 + io.raw(bit_width(value).wrapping_sub(15) & 31, 5).min(17) };
    if width < 2 {
        return width;
    }
    let top = (width - 1).min(3);
    let rest = width - 1 - top;
    let v = 1 << top | (code_single(io, tops, symbol, value >> rest & ((1 << top) - 1)) & ((1 << top) - 1));
    if rest != 0 { v << rest | raw_bits(io, value & ((1 << rest) - 1), rest) } else { v }
}
/// Codes a symbol with the average of two tables of the same set, or even with one that learns twice as fast.
#[inline(always)]
fn code_twice(io: &mut impl Cursor, set: &mut impl Set, i: u32, j: u32, symbol: u32) -> u32 {
    let symbol = io.code(average(set.get(i), set.get(j)), symbol);
    set.learn(i, symbol);
    set.learn(j, symbol);
    symbol
}
#[inline(always)]
const fn zigzag(v: u32) -> u32 {
    v << 1 ^ (v >> 31).wrapping_neg()
}
#[inline(always)]
const fn unzigzag(v: u32) -> u32 {
    v >> 1 ^ (v & 1).wrapping_neg()
}

// ------------------------------------------------------------------------------------------------------------------
// Exception table of x64: begin, end and unwind information of every function
// ------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(C)]
pub struct ExceptionTables {
    /// How the last function began, alignment of its end.
    begin_by_last: NibbleSet<8, 16>,
    /// That alignment alone.
    begin_by_end: NibbleSet<16>,
    begin_step: NibbleSet<2, 16>,
    gap: NibbleSet<16>,
    gap_top: NibbleSet<16>,
    /// The last choice, how the function begins.
    info_by_last: NibbleSet<16, 8>,
    info_by_trust: NibbleSet<TRUSTS, 8>,
    rank: NibbleSet<16>,
    /// Up or down, size of the last function.
    step: NibbleSet<2, 16>,
    near_by_last: NibbleSet<16>,
    near: NibbleSet<1>,
    near_top: NibbleSet<16>,
    /// The choice, size of the last function with this information.
    size_by_info: NibbleSet<16, 16>,
    /// The choice, size of the last function.
    size_by_last: NibbleSet<16, 16>,
    size_top: NibbleSet<16>,
}

// How a function begins. Compilers align functions and often leave room for a hot patch in front of them.
const STEPS: u32 = 4;
const BYTES: u32 = 5;
const ELSEWHERE: u32 = 6;
#[inline(always)]
fn aligned(way: u32, end: u32) -> u32 {
    const SPARE: [u8; 4] = [0, 0, 6, 6];
    const ALIGN: [u8; 4] = [0, 15, 15, 3];
    let (spare, align) = (SPARE[way as usize & 3] as u32, ALIGN[way as usize & 3] as u32);
    end.wrapping_add(spare + align) & !align
}
#[inline(always)]
fn begins(begin: u32, end: u32) -> u32 {
    if let Some(way) = (0..STEPS).find(|&way| aligned(way, end) == begin) {
        return way;
    }
    let steps = begin.wrapping_sub(aligned(1, end));
    if steps % 16 == 0 && steps < 256 {
        STEPS
    } else if begin.wrapping_sub(end) < 16 {
        BYTES
    } else {
        ELSEWHERE
    }
}

// The choice for unwind information: two guesses, classes of ranks among the recent ones, a step of up to 64 bytes from
// the last new one, a bigger step, anything.
const RECENT: usize = 1024;
const RECENT0: u32 = 2;
const UP: u32 = RECENT0 + RecentValues::<RECENT>::CLASSES;
const DOWN: u32 = UP + 1;
const NEAR: u32 = UP + 2;
const FAR: u32 = UP + 3;
const _: () = assert!(FAR == 15);

pub struct ExceptionTable {
    guess_a: Guesses<u32, 2048>, // what followed the last information
    guess_b: Guesses<u32, 2048>, // ... the last two
    recent: RecentValues<RECENT>,
    size_of: [u8; 1024], // width of the size of the last function with this information
}
impl ExceptionTable {
    const ENTRY: usize = 12;
    /// Most symbols per entry.
    const SYMBOLS: usize = 28;

    pub fn reset(&mut self) {
        self.guess_a.reset();
        self.guess_b.reset();
        self.recent.reset();
        self.size_of.fill(0);
    }
    pub unsafe fn run<P: Port>(&mut self, port: &mut P, tables: &mut ExceptionTables, data: *mut u8, size: usize) {
        let mut cursor = port.open(size / Self::ENTRY * Self::SYMBOLS + Self::ENTRY);
        let io = &mut cursor;
        let mut bytes = TableBytes::<P::Cursor>::new(data, size);
        let (mut last_end, mut info1, mut info2, mut last_new) = (0u32, 0u32, 0u32, 0u32);
        let (mut last_way, mut last_choice, mut last_size) = (0, 0, 0);
        while bytes.left >= Self::ENTRY {
            // Where the function begins: right behind the last one, or where the padding ends.
            let begin = bytes.peek::<u32>(0);
            let end16 = last_end % 16;
            let way = if P::Cursor::DECODE { 0 } else { begins(begin, last_end) };
            let way =
                code_mixed(io, &mut tables.begin_by_last, last_way * 16 + end16, &mut tables.begin_by_end, end16, way)
                    & 7;
            let gap = begin.wrapping_sub(last_end);
            let start = if way < STEPS {
                aligned(way, last_end)
            } else if way == STEPS {
                let from = aligned(1, last_end);
                let steps = begin.wrapping_sub(from) / 16;
                from.wrapping_add(16 * code_single(io, &mut tables.begin_step, end16, steps))
            } else if way == BYTES {
                last_end.wrapping_add(code_single(io, &mut tables.begin_step, 16 + end16, gap))
            } else {
                let set = &mut tables.gap;
                let width = |io: &mut _, s| code_twice(io, set, last_way, 8 + last_way, s);
                last_end.wrapping_add(code_number(io, width, &mut tables.gap_top, gap))
            };

            // Unwind information. Many functions share theirs; the rest is mostly in the order of the functions.
            let info = bytes.peek::<u32>(8);
            let known_end = bytes.peek::<u32>(4);
            bytes.put(start);
            let a = Guesses::<u32, 2048>::slot((info1 as u64) << 8 | 3);
            let b =
                Guesses::<u32, 2048>::slot(((info1 as u64) << 32 | info2 as u64).wrapping_mul(0xd6e8_feb8_6659_fd93));
            let (guess_a, guess_b) = (self.guess_a.value(a), self.guess_b.value(b));
            let trust = trust_context(self.guess_a.level(a), self.guess_b.level(b), guess_a == guess_b);
            let step = info.wrapping_sub(last_new);
            let (mut choice, mut rank) = (0, 0);
            if !P::Cursor::DECODE {
                choice = if info == guess_a {
                    0
                } else if info == guess_b {
                    1
                } else {
                    rank = self.recent.find(info);
                    if rank < RECENT as u32 {
                        RECENT0 + RecentValues::<RECENT>::class_of(rank)
                    } else if step % 4 == 0 && step.wrapping_sub(4) < 64 {
                        UP
                    } else if step % 4 == 0 && step.wrapping_neg().wrapping_sub(4) < 64 {
                        DOWN
                    } else if step % 4 == 0 && zigzag(step) < 1 << 20 {
                        NEAR
                    } else {
                        FAR
                    }
                };
            }
            choice = code_mixed(
                io,
                &mut tables.info_by_last,
                last_choice * 8 + way,
                &mut tables.info_by_trust,
                trust * 8 + way,
                choice,
            );
            let to;
            if choice < RECENT0 {
                to = if choice != 0 { guess_b } else { guess_a };
            } else {
                if choice < UP {
                    rank = RecentValues::<RECENT>::code_rank(io, &mut tables.rank, choice - RECENT0, rank);
                    to = self.recent.get(rank);
                } else {
                    rank = RECENT as u32 - 1;
                    to = match choice {
                        UP => {
                            let n = code_single(io, &mut tables.step, last_size, (step / 4).wrapping_sub(1));
                            last_new.wrapping_add(4 + 4 * n)
                        }
                        DOWN => {
                            let back = (step.wrapping_neg() / 4).wrapping_sub(1);
                            let n = code_single(io, &mut tables.step, 16 + last_size, back);
                            last_new.wrapping_sub(4 + 4 * n)
                        }
                        NEAR => {
                            let (by_last, near) = (&mut tables.near_by_last, &mut tables.near);
                            let width = |io: &mut _, s| code_mixed(io, by_last, last_choice, near, 0, s);
                            let v = zigzag((step as i32 >> 2) as u32);
                            let v = unzigzag(code_number(io, width, &mut tables.near_top, v));
                            last_new.wrapping_add(v.wrapping_mul(4))
                        }
                        _ => raw_bits(io, info, 32),
                    };
                    last_new = to;
                }
                self.recent.to_front(rank, to);
            }
            self.guess_a.learn(a, to);
            self.guess_b.learn(b, to);

            let usual = &mut self.size_of[hash(to as u64, 10) as usize];
            let (by_info, by_last) = (&mut tables.size_by_info, &mut tables.size_by_last);
            let (i, j) = (choice * 16 + *usual as u32, choice * 16 + last_size);
            let width = |io: &mut _, s| code_mixed(io, by_info, i, by_last, j, s);
            let length = code_number(io, width, &mut tables.size_top, known_end.wrapping_sub(start));
            last_end = start.wrapping_add(length);
            last_size = bit_width(length).min(15);
            *usual = last_size as u8;
            bytes.put(last_end);
            bytes.put(to);
            info2 = core::mem::replace(&mut info1, to);
            last_way = way;
            last_choice = choice;
        }
        bytes.raw(io);
        port.close(cursor);
    }
}

// ------------------------------------------------------------------------------------------------------------------
// Sorted lists of code addresses, each followed by a byte of flags or not
// ------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(C)]
pub struct ListTables {
    low: NibbleSet<16>,
    /// Widths of the last two steps.
    step_by_two: NibbleSet<16, 16>,
    step_by_one: NibbleSet<16>,
    step_top: NibbleSet<16>,
    flags: NibbleSet<16, 16>,
    flags_high: NibbleSet<16>,
}

pub unsafe fn address_list<P: Port>(port: &mut P, tables: &mut ListTables, data: *mut u8, size: usize, flagged: bool) {
    let entry = 4 + flagged as usize;
    let mut cursor = port.open(size / entry * 10 + entry);
    let io = &mut cursor;
    let mut bytes = TableBytes::<P::Cursor>::new(data, size);
    let mut last = 0u32;
    let (mut step1, mut step2, mut flags1, mut flags2) = (0, 0, 0, 0);
    while bytes.left >= entry {
        let address = bytes.peek::<u32>(0);
        let low = code_single(io, &mut tables.low, last % 16, address % 16);
        let (by_two, by_one) = (&mut tables.step_by_two, &mut tables.step_by_one);
        let width = |io: &mut _, s| code_mixed(io, by_two, step1 * 16 + step2, by_one, step1, s);
        let known = (address >> 4).wrapping_sub(last >> 4) & 0x0fff_ffff;
        let step = code_number(io, width, &mut tables.step_top, known);
        last = (last >> 4).wrapping_add(step) << 4 | low;
        bytes.put(last);
        step2 = core::mem::replace(&mut step1, bit_width(step).min(15));
        if !flagged {
            continue;
        }
        let flags = bytes.peek::<u8>(0) as u32;
        let f = code_single(io, &mut tables.flags, flags1 * 16 + flags2, flags % 16);
        bytes.put((code_single(io, &mut tables.flags_high, f, flags >> 4) << 4 | f) as u8);
        flags2 = core::mem::replace(&mut flags1, f);
    }
    bytes.raw(io);
    port.close(cursor);
}

// ------------------------------------------------------------------------------------------------------------------
// Base relocations: for every page with pointers in it a header, then their offsets in the page
// ------------------------------------------------------------------------------------------------------------------

#[derive(Clone, Copy)]
#[repr(C)]
pub struct RelocationTables {
    page: NibbleSet<16>,
    page_top: NibbleSet<16>,
    kind: NibbleSet<2>,
    /// Width of the pointers, the last two steps.
    step_by_two: NibbleSet<32, 16>,
    /// ..., the last step, distance to the end of the page.
    step_by_place: NibbleSet<32, 4>,
    rest: NibbleSet<2, 16>,
}

// Steps from one entry to the next.
const END: u32 = 14;
const FIRST: [u16; 16] = [4, 8, 12, 16, 0, 9, 17, 25, 33, 49, 65, 97, 129, 257, 0, 0];
const BITS: [u8; 16] = [0, 0, 0, 0, 3, 3, 3, 3, 4, 4, 5, 5, 7, 12, 0, 0];
fn classify(step: u32) -> u32 {
    if matches!(step, 4 | 8 | 12 | 16) {
        return step / 4 - 1;
    }
    let mut s = 4;
    while s < 13 && step >= FIRST[s + 1] as u32 {
        s += 1;
    }
    s as u32
}

pub unsafe fn relocations<P: Port>(port: &mut P, tables: &mut RelocationTables, data: *mut u8, size: usize) {
    let mut bytes = TableBytes::<P::Cursor>::new(data, size);
    let (mut last_page, mut last_kind, mut last_width, mut step1, mut step2) = (0u32, 0, 0, 0, 0);
    while bytes.left >= 8 {
        let limit = (bytes.left - 8).min(2 * 4096) / 2;
        let mut cursor = port.open(limit * 3 + 32);
        let io = &mut cursor;
        // Type 0 says that the rest is something else.
        let kind = if P::Cursor::DECODE { 0 } else { check_relocations(bytes.at, bytes.left) };
        let kind = code_single(io, &mut tables.kind, (last_kind != 0) as u32, kind);
        if kind == 0 {
            port.close(cursor);
            break;
        }
        let page = bytes.peek::<u32>(0);
        let set = &mut tables.page;
        let width = |io: &mut _, s| code_twice(io, set, last_width, last_width, s);
        let known = page.wrapping_sub(last_page) >> 12 & 0xfffff;
        let pages = code_number(io, width, &mut tables.page_top, known);
        last_page = last_page.wrapping_add(pages << 12);
        last_width = bit_width(pages).min(15);
        let entries = (bytes.peek::<u32>(4) as usize).wrapping_sub(8) / 2; // encoder only
        let header = bytes.at;
        bytes.put(last_page);
        bytes.put(0u32);

        let wide = (kind == 10) as u32;
        let unit = if wide != 0 { 8 } else { 4 };
        let mut offset = -unit;
        let mut n = 0;
        loop {
            let (mut symbol, mut rest) = (END, 0);
            if !P::Cursor::DECODE {
                let e = if n < entries { bytes.peek::<u16>(0) } else { 0 };
                if e != 0 {
                    let step = ((e & 0xfff) as i32 - offset) as u32;
                    symbol = classify(step);
                    rest = step - FIRST[symbol as usize] as u32;
                }
            }
            let place = if offset < 4096 - 256 {
                0
            } else if offset < 4096 - 64 {
                1
            } else if offset < 4096 - 2 * unit {
                2
            } else {
                3
            };
            symbol = code_mixed(
                io,
                &mut tables.step_by_two,
                (wide * 16 + step1) * 16 + step2,
                &mut tables.step_by_place,
                (wide * 16 + step1) * 4 + place,
                symbol,
            );
            step2 = core::mem::replace(&mut step1, symbol);
            if symbol >= END || n >= limit {
                break;
            }
            let mut bits = BITS[symbol as usize] as u32;
            let mut v = 0;
            if bits > 4 {
                v = io.raw(rest >> 4, bits - 4) << 4;
                bits = 4;
            }
            if bits != 0 {
                v |= code_single(io, &mut tables.rest, wide * 16 + symbol, rest & 15);
            }
            offset = offset.wrapping_add((FIRST[symbol as usize] as u32 + v) as i32);
            bytes.put((kind << 12 | offset as u32 & 0xfff) as u16);
            n += 1;
        }
        if n % 2 != 0 && bytes.left >= 2 {
            bytes.put(0u16);
            n += 1;
        }
        if P::Cursor::DECODE {
            store(header.add(4), (8 + 2 * n) as u32);
        }
        last_kind = kind;
        port.close(cursor);
    }
    while bytes.left > 0 {
        let chunk = bytes.left.min(4096);
        let mut cursor = port.open(chunk * 2);
        let mut part = TableBytes::<P::Cursor>::new(bytes.at, chunk);
        part.raw(&mut cursor);
        port.close(cursor);
        bytes.at = bytes.at.add(chunk);
        bytes.left -= chunk;
    }
}

/// The type of pointers in a well-formed block of relocations at `p`, or 0. `left` >= 8.
pub unsafe fn check_relocations(p: *const u8, left: usize) -> u32 {
    let (page, size) = (load::<u32>(p) as usize, load::<u32>(p.add(4)) as usize);
    if page % 4096 != 0 || size % 4 != 0 || size < 12 || size > left || size > 8 + 2 * 4096 {
        return 0;
    }
    let kind = load::<u16>(p.add(8)) >> 12;
    if kind != 3 && kind != 10 {
        return 0;
    }
    let mut last = -1;
    for at in (8..size).step_by(2) {
        let e = load::<u16>(p.add(at));
        let offset = (e & 0xfff) as i32;
        if e == 0 && at == size - 2 && at > 8 {
            break; // padding
        }
        if e >> 12 != kind || offset <= last {
            return 0;
        }
        last = offset;
    }
    kind as u32
}

#[derive(Clone, Copy)]
#[repr(C)]
pub struct PeTables {
    pub exceptions: ExceptionTables,
    pub lists: ListTables,
    pub relocations: RelocationTables,
}
