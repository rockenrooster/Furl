//! The data of a scan: from Huffman codes to coefficients and back to the very same bits.
//!
//! Only what can be written in no other way is accepted, so that nobody has to remember how it was written.
use core::arch::x86_64::*;
use core::ops::Range;

use super::head::Codes;
use crate::base::heap::Roomy;
use crate::base::{Buffer, SLACK, likely, load, store, unlikely};

/// The coefficients of a block in the order of the file, from coarse to fine. All that are not in `there` are zero.
#[derive(Clone, Copy)]
#[repr(C, align(32))]
pub struct Block {
    pub at: [i16; 64],
    /// Bit k: number k is not zero. The first one, which says how bright all of it is, does not count.
    pub there: u64,
}
impl Block {
    pub const EMPTY: Self = Self { at: [0; 64], there: 0 };
    pub fn of(at: &[i16; 64]) -> Self {
        let mut there = 0;
        unsafe {
            let part = |i: usize| -> __m256i { load(at.as_ptr().add(16 * i).cast()) };
            for half in 0..2 {
                // packed in two lanes, which have to come behind each other again
                let bytes =
                    _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi16(part(2 * half), part(2 * half + 1)));
                let zeros = _mm256_movemask_epi8(_mm256_cmpeq_epi8(bytes, _mm256_setzero_si256())) as u32;
                there |= u64::from(!zeros) << (32 * half);
            }
        }
        Self { at: *at, there: there & !1 }
    }
    #[inline(always)]
    pub fn clear(&mut self) {
        unsafe {
            let p = self.at.as_mut_ptr().cast::<u8>();
            for i in 0..4 {
                store(p.add(32 * i), _mm256_setzero_si256());
            }
        }
        self.there = 0;
    }
}
/// Sizes of coefficients in bits, more than any program writes.
pub const MOST_BITS: u32 = 11;
/// How bright a block can be, up or down.
pub const MOST_DC: i32 = 1 << 14;

// ---- reading

/// Data without the zeros behind every FF, and without the marks between intervals.
#[derive(Default)]
pub struct Plain {
    pub bytes: Buffer<u8>,
    /// Where a mark stood, counted without zeros and marks.
    pub marks: Vec<u32>,
    /// Behind which bytes a zero has been left out.
    zeros: Vec<u32>,
}
impl Plain {
    /// Takes everything up to the first thing that does not belong to the scan, and returns how much that is. Marks have to be numbered
    /// in turns, beginning with `next`.
    pub fn read(&mut self, from: &[u8], mut next: u8) -> usize {
        self.bytes.resize(from.len());
        self.marks.clear();
        self.zeros.clear();
        let to = self.bytes.mut_ptr();
        let (mut i, mut n) = (0, 0);
        loop {
            // whole vectors as long as there is nothing special
            while i + 32 <= from.len() {
                unsafe {
                    let x: __m256i = load(from.as_ptr().add(i));
                    store(to.add(n), x);
                    let found = _mm256_movemask_epi8(_mm256_cmpeq_epi8(x, _mm256_set1_epi8(-1))) as u32;
                    if found != 0 {
                        let k = found.trailing_zeros() as usize;
                        (i, n) = (i + k, n + k);
                        break;
                    }
                }
                (i, n) = (i + 32, n + 32);
            }
            while i < from.len() && from[i] != 0xff {
                self.bytes[n] = from[i];
                (i, n) = (i + 1, n + 1);
            }
            match from.get(i + 1) {
                Some(0) => {
                    self.bytes[n] = 0xff;
                    (i, n) = (i + 2, n + 1);
                    self.zeros.add(n as u32);
                }
                Some(&m) if m == 0xd0 + next => {
                    next = (next + 1) & 7;
                    i += 2;
                    self.marks.add(n as u32);
                }
                _ => break,
            }
        }
        self.bytes.resize(n);
        self.bytes.clear_slack();
        i
    }
    /// Where a byte lies in what has been read. A mark in front of it comes before that.
    pub fn place(&self, at: usize) -> usize {
        let before = |list: &[u32]| list.partition_point(|x| *x as usize <= at);
        at + before(&self.zeros) + 2 * before(&self.marks)
    }
}

const LOOK: u32 = 11;
/// Tells what comes next: how many bits it takes with those of the number, how many of these belong to the number, and how many zeros come
/// before it. 0: a longer code, or none.
pub struct Reading {
    quick: [u16; 1 << LOOK],
    /// For longer codes: the first code of the next length, as if it had 16 bits; and what comes for them, by code.
    ends: [u32; 17],
    first: [u32; 17],
    long: Vec<u8>,
}
impl Reading {
    pub fn new(codes: &Codes) -> Self {
        let mut r = Self { quick: [0; 1 << LOOK], ends: [0; 17], first: [0; 17], long: Vec::new() };
        let mut before = 0;
        codes.each(|symbol, code, n| {
            if n != before {
                (r.first[n as usize], before) = ((code << (16 - n)) | (r.long.len() as u32) << 16, n);
            }
            r.ends[n as usize] = (code + 1) << (16 - n);
            r.long.push(symbol);
            let size = u32::from(symbol) & 15;
            if n <= LOOK && n + size < 32 {
                let entry = (n + size) | size << 5 | (u32::from(symbol) >> 4) << 9;
                let at = (code << (LOOK - n)) as usize;
                r.quick[at..at + (1 << (LOOK - n))].fill(entry as u16);
            }
        });
        r
    }
    /// The same for any code, from the next bits. None if there is no such code.
    #[cold]
    fn slow(&self, bits: u64) -> Option<u32> {
        let top = (bits >> 48) as u32;
        let n = (1..=16).find(|n| top < self.ends[*n])?;
        let i = (self.first[n] >> 16) + ((top - (self.first[n] & 0xffff)) >> (16 - n));
        let symbol = u32::from(self.long[i as usize]);
        Some((n as u32 + (symbol & 15)) | (symbol & 15) << 5 | (symbol >> 4) << 9)
    }
    #[inline(always)]
    pub fn next(&self, bits: u64) -> Option<u32> {
        let e = u32::from(self.quick[(bits >> (64 - LOOK)) as usize]);
        if likely(e != 0) { Some(e) } else { self.slow(bits) }
    }
}
/// Bits stand for numbers in such a way that both signs of a size follow each other.
#[inline(always)]
fn number(bits: u64, size: u32) -> i32 {
    let v = (bits >> (64 - size)) as i32;
    if (bits as i64) < 0 { v } else { v - (1 << size) + 1 }
}

/// A place in data without marks.
#[derive(Clone, Copy)]
pub struct BitReader<'a> {
    bytes: &'a [u8],
    pub at: u64,
}
impl<'a> BitReader<'a> {
    /// # Safety
    /// `bytes` can be read `SLACK` bytes past their end.
    pub unsafe fn new(bytes: &'a [u8], at: u64) -> Self {
        // a buffer without anything in it has nothing behind it either
        static NOTHING: [u8; SLACK] = [0; SLACK];
        Self { bytes: if bytes.is_empty() { &NOTHING[..0] } else { bytes }, at }
    }
    /// The next 57 bits and some more, zeros behind the end.
    #[inline(always)]
    pub fn see(&self) -> u64 {
        const { assert!(SLACK >= 16) };
        let byte = (self.at >> 3) as usize;
        let v =
            if likely(byte <= self.bytes.len()) { unsafe { load::<u64>(self.bytes.as_ptr().add(byte)) } } else { 0 };
        v.swap_bytes() << (self.at & 7)
    }
    pub fn is_inside(&self) -> bool {
        self.at <= 8 * self.bytes.len() as u64
    }
    /// The coefficients of a block, which has none so far. Returns the difference of the first one to that of the block before.
    #[inline(always)]
    pub fn block(&mut self, of_dc: &Reading, of_ac: &Reading, to: &mut Block) -> Option<i32> {
        let mut bits = self.see();
        let e = of_dc.next(bits)?;
        let (mut used, size) = (e & 31, e >> 5 & 15);
        if unlikely(e >> 9 != 0 || size > MOST_BITS) {
            return None;
        }
        let dc = if size == 0 { 0 } else { number(bits << (used - size), size) };
        bits <<= used;
        let (mut k, mut there) = (1, 0);
        loop {
            // 33 bits or more are enough for whatever comes
            if used > 24 {
                self.at += u64::from(used);
                (bits, used) = (self.see(), 0);
            }
            let e = of_ac.next(bits)?;
            let (all, size) = (e & 31, e >> 5 & 15);
            if unlikely(size == 0) {
                used += all;
                if e >> 9 == 0 {
                    break;
                }
                // sixteen zeros, and then something has to come
                k += 16;
                bits <<= all;
                if e >> 9 != 15 || k > 63 || of_ac.next(bits)? >> 5 == 0 {
                    return None;
                }
            } else {
                k += e >> 9;
                if unlikely(k > 63 || size > MOST_BITS) {
                    return None;
                }
                to.at[k as usize] = number(bits << (all - size), size) as i16;
                there |= 1u64 << k;
                used += all;
                bits <<= all;
                k += 1;
                if unlikely(k == 64) {
                    break;
                }
            }
        }
        self.at += u64::from(used);
        to.there = there;
        Some(dc)
    }
    // The same in single steps, for scans of progressive pictures.
    pub fn dc(&mut self, codes: &Reading) -> Option<i32> {
        let (zeros, size) = self.pair(codes)?;
        (zeros == 0 && size <= MOST_BITS).then(|| self.number(size))
    }
    /// How many zeros come first, and the size of the number behind them.
    #[inline(always)]
    pub fn pair(&mut self, codes: &Reading) -> Option<(u32, u32)> {
        let e = codes.next(self.see())?;
        self.at += u64::from((e & 31) - (e >> 5 & 15));
        Some((e >> 9, e >> 5 & 15))
    }
    #[inline(always)]
    pub fn number(&mut self, size: u32) -> i32 {
        if size == 0 {
            return 0;
        }
        let v = number(self.see(), size);
        self.at += u64::from(size);
        v
    }
    /// At most sixteen bits.
    #[inline(always)]
    pub fn take(&mut self, n: u32) -> u32 {
        let v = (self.see() >> 32) as u32;
        self.at += u64::from(n);
        if n == 0 { 0 } else { v >> (32 - n) }
    }
    /// On to the next whole byte. The bits before it have to be all the same, which are returned; 2 if there are none.
    pub fn align(&mut self) -> Option<u32> {
        let n = (self.at.wrapping_neg() & 7) as u32;
        if n == 0 {
            return Some(2);
        }
        let rest = self.see() >> (64 - n);
        self.at += u64::from(n);
        match rest {
            0 => Some(0),
            x if x + 1 == 1 << n => Some(1),
            _ => None,
        }
    }
}

// ---- writing

/// What to write for every symbol: the code, and below that its length.
pub struct Writing([u32; 256]);
impl Writing {
    pub fn new(codes: &Codes) -> Self {
        let mut all = [0; 256];
        codes.each(|symbol, code, n| all[usize::from(symbol)] = code << 8 | n);
        Self(all)
    }
}

/// Puts bits one behind the other and a zero behind every FF.
pub struct BitWriter {
    at: *mut u8,
    end: *mut u8,
    /// The lower `count` of these are still to be written.
    bits: u64,
    count: u32,
    /// Something had to be written for which there is no code.
    pub missing: bool,
}
/// Room that the largest block takes, twice as much because of the zeros.
const BLOCK_ROOM: usize = 2 * (64 * 4 + 16);
impl BitWriter {
    /// # Safety
    /// Everything in `to` belongs to it alone.
    pub unsafe fn new(to: Range<*mut u8>, bits: u32, count: u32) -> Self {
        Self { at: to.start, end: to.end, bits: bits.into(), count, missing: false }
    }
    fn room(&self) -> usize {
        self.end as usize - self.at as usize
    }
    /// Everything has been written, and there is no room for more.
    pub fn is_done(&self) -> bool {
        self.at == self.end && self.count == 0 && !self.missing
    }
    /// At most 32 bits at a time.
    #[inline(always)]
    fn put(&mut self, v: u32, n: u32) {
        self.bits = self.bits << n | u64::from(v);
        self.count += n;
    }
    /// Writes whole bytes if there are four or more. There has to be room for ten bytes.
    #[inline(always)]
    unsafe fn pass_on(&mut self) {
        if self.count >= 32 {
            self.count -= 32;
            let v = (self.bits >> self.count) as u32;
            // unless one of them is FF
            if likely((!v).wrapping_sub(0x0101_0101) & v & 0x8080_8080 == 0) {
                store(self.at, v.swap_bytes());
                self.at = self.at.add(4);
            } else {
                self.with_zeros(v, 4);
            }
        }
    }
    #[inline(never)]
    unsafe fn with_zeros(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            let b = (v >> (8 * i)) as u8;
            *self.at = b;
            self.at = self.at.add(1);
            if b == 0xff {
                *self.at = 0;
                self.at = self.at.add(1);
            }
        }
    }
    /// A block, if there is room for any. `dc`: difference to the one before.
    ///
    /// # Safety
    /// `room()` is at least `BLOCK_ROOM`.
    #[inline(always)]
    unsafe fn put_block(&mut self, dc: i32, b: &Block, of_dc: &Writing, of_ac: &Writing) {
        let bits_of = |v: i32| 32 - v.unsigned_abs().leading_zeros();
        let low = |v: i32, n: u32| (v + (v >> 31)) as u32 & ((1 << n) - 1);
        let mut missing = false;
        let mut code = |w: &mut Self, e: u32, v: i32, n: u32| {
            missing |= e == 0;
            w.put(e >> 8 << n | low(v, n), (e & 31) + n);
            w.pass_on();
        };
        let n = bits_of(dc);
        code(self, of_dc.0[n as usize & 255], dc, n);
        let (mut left, mut next) = (b.there, 1);
        while left != 0 {
            let k = left.trailing_zeros();
            left &= left - 1;
            let mut run = k - next;
            while unlikely(run > 15) {
                code(self, of_ac.0[0xf0], 0, 0);
                run -= 16;
            }
            let v = i32::from(b.at[k as usize & 63]);
            let n = bits_of(v);
            code(self, of_ac.0[(run << 4 | (n & 15)) as usize], v, n);
            next = k + 1;
        }
        if next != 64 {
            code(self, of_ac.0[0], 0, 0);
        }
        self.missing |= missing;
    }
    /// False if there is no room for it.
    #[inline(always)]
    pub fn block(&mut self, dc: i32, b: &Block, of_dc: &Writing, of_ac: &Writing) -> bool {
        if likely(self.room() >= BLOCK_ROOM) {
            unsafe { self.put_block(dc, b, of_dc, of_ac) };
            return true;
        }
        self.block_at_the_end(dc, b, of_dc, of_ac)
    }
    #[cold]
    fn block_at_the_end(&mut self, dc: i32, b: &Block, of_dc: &Writing, of_ac: &Writing) -> bool {
        self.aside(|w| unsafe { w.put_block(dc, b, of_dc, of_ac) })
    }
    /// Lets f write somewhere else, and takes that over if there is room for it.
    fn aside(&mut self, f: impl FnOnce(&mut Self)) -> bool {
        let mut room = [0u8; BLOCK_ROOM + 16];
        let (at, end) = (self.at, self.end);
        let own = room.as_mut_ptr_range();
        (self.at, self.end) = (own.start, own.end);
        f(self);
        let n = self.at as usize - own.start as usize;
        (self.at, self.end) = (at, end);
        if n > self.room() {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(own.start, self.at, n);
            self.at = self.at.add(n);
        }
        true
    }
    // The same in single steps, for scans of progressive pictures. All are false if there is no room.
    /// At most sixteen bits.
    #[inline(always)]
    pub fn bits(&mut self, v: u32, n: u32) -> bool {
        if likely(self.room() >= 16) {
            self.put(v, n);
            unsafe { self.pass_on() };
            return true;
        }
        self.aside(|w| unsafe {
            w.put(v, n);
            w.pass_on();
        })
    }
    /// False as well if there is no code for it.
    #[inline(always)]
    pub fn symbol(&mut self, codes: &Writing, symbol: u32) -> bool {
        let e = codes.0[symbol as usize & 255];
        e != 0 && self.bits(e >> 8, e & 31)
    }
    pub fn dc(&mut self, step: i32, codes: &Writing) -> bool {
        let n = 32 - step.unsigned_abs().leading_zeros();
        let bits = (step + (step >> 31)) as u32 & ((1 << n) - 1);
        self.symbol(codes, n) && self.bits(bits, n)
    }
    /// Fills the last byte with ones or zeros, and puts a mark behind it if there is to be one.
    pub fn align(&mut self, ones: bool, mark: Option<u8>) -> bool {
        self.aside(|w| {
            let n = w.count.wrapping_neg() & 7;
            w.put(if ones { (1 << n) - 1 } else { 0 }, n);
            unsafe {
                let (v, bytes) = (w.bits as u32, w.count / 8);
                w.count = 0;
                w.with_zeros(v, bytes);
                if let Some(mark) = mark {
                    *w.at = 0xff;
                    *w.at.add(1) = 0xd0 + mark;
                    w.at = w.at.add(2);
                }
            }
        })
    }
    /// Bytes as they are, behind whole ones.
    pub fn bytes(&mut self, all: &[u8]) -> bool {
        if !self.stop() || self.room() < all.len() {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(all.as_ptr(), self.at, all.len());
            self.at = self.at.add(all.len());
        }
        true
    }
    /// Writes all whole bytes and forgets the rest, which somebody else writes. False if there is no room.
    pub fn stop(&mut self) -> bool {
        self.aside(|w| unsafe {
            let bytes = w.count / 8;
            let rest = w.count % 8;
            let v = (w.bits >> rest) as u32;
            w.count = 0;
            w.with_zeros(v, bytes);
        })
    }
}
