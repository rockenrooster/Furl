//! Unpacks files packed with LZ4, as the program `lz4` makes them. The library of Windows cannot, and would start that program instead.
//!
//! A file has frames, one behind the other. Each says how it was made and is followed by blocks of at most 4 MB, with checksums (xxHash) of what
//! is packed, of what comes out, or none. Programs from before 2013, and the kernel of Linux, make another kind that has nothing but blocks of 8 MB.
use core::ops::Range;

use super::reader::Unpacker;
use crate::base::heap::Roomy;
use crate::base::simd::*;
use crate::base::{Buffer, Fault, Res, likely, load, store, unlikely};
use crate::codec::deflate::Portions;
use crate::{Errc, Error};

const FRAME: u32 = 0x184d_2204;
const OLD_FRAME: u32 = 0x184c_2102;
/// Whether something begins here that only says how long it is, for programs that know what it means.
const fn is_skipped(magic: u32) -> bool {
    magic & 0xffff_fff0 == 0x184d_2a50
}
/// Of what came before, as far as blocks may look back.
const WINDOW: usize = 64 << 10;

/// What a file begins with, behind all that is to be skipped. `read_at` returns how much there was.
pub fn is_lz4(mut read_at: impl FnMut(u64, &mut [u8]) -> Res<usize>) -> Res<bool> {
    let mut at = 0u64;
    // others have such things as well, but nobody needs many of them
    for _ in 0..16 {
        let mut head = [0; 8];
        let there = read_at(at, &mut head)?;
        let number = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
        if there >= 4 && matches!(number(0), FRAME | OLD_FRAME) {
            return Ok(true);
        }
        if there < 8 || !is_skipped(number(0)) {
            return Ok(false);
        }
        at += 8 + u64::from(number(4));
    }
    Ok(false)
}

#[derive(Clone, Copy)]
struct Frame {
    old: bool,
    /// Blocks know what came before them.
    linked: bool,
    checks_blocks: bool,
    checks_all: bool,
    /// Bytes that a block can have.
    most: usize,
    size: Option<u64>,
}
pub struct Lz4<P> {
    input: P,
    /// Of the last portion, from `at` on.
    held: Vec<u8>,
    at: usize,
    frame: Option<Frame>,
    first: bool,
    /// As it is packed.
    block: Buffer<u8>,
    /// Blocks that know what came before stand here one behind the other, up to `end`.
    out: Buffer<u8>,
    end: usize,
    /// What has come out of this frame.
    size: u64,
    check: Xxh32,
}
impl<P: Portions> Lz4<P> {
    pub fn new(input: P) -> Self {
        let (held, block, out) = (Vec::new(), Buffer::new(), Buffer::new());
        Self { input, held, at: 0, frame: None, first: true, block, out, end: 0, size: 0, check: Xxh32::new() }
    }
    /// What there is of the last portion, or the next one. Empty at the end.
    fn portion(&mut self) -> Res<&[u8]> {
        if self.at == self.held.len() {
            self.held.clear();
            self.at = 0;
            self.held.add_all(self.input.next()?);
        }
        Ok(&self.held[self.at..])
    }
    /// Fills `to`, and returns how much there was for it.
    fn read(&mut self, to: &mut [u8]) -> Res<usize> {
        let mut done = 0;
        while done != to.len() {
            let there = self.portion()?;
            let n = there.len().min(to.len() - done);
            if n == 0 {
                break;
            }
            to[done..done + n].copy_from_slice(&there[..n]);
            self.at += n;
            done += n;
        }
        Ok(done)
    }
    fn bytes<const N: usize>(&mut self) -> Res<[u8; N]> {
        let mut b = [0; N];
        if self.read(&mut b)? == N { Ok(b) } else { Err(Fault::Damaged) }
    }
    fn number(&mut self) -> Res<u32> {
        self.bytes().map(u32::from_le_bytes)
    }
    /// A number that is not zero, or None if that was all. Only zeros may follow then: they fill up tapes.
    fn number_if_any(&mut self) -> Res<Option<u32>> {
        let mut b = [0; 4];
        if self.read(&mut b)? == 4 && b != [0; 4] {
            return Ok(Some(u32::from_le_bytes(b)));
        }
        let mut zeros = b == [0; 4];
        while zeros {
            let there = self.portion()?;
            if there.is_empty() {
                return Ok(None);
            }
            zeros = there.iter().all(|b| *b == 0);
            self.at = self.held.len();
        }
        Err(Fault::Damaged)
    }

    /// False at the end of the file.
    fn begin(&mut self) -> Res<bool> {
        let Some(magic) = self.number_if_any()? else {
            return if self.first { Err(Fault::Damaged) } else { Ok(false) };
        };
        self.begin_with(magic)?;
        Ok(true)
    }
    fn begin_with(&mut self, magic: u32) -> Res {
        self.first = false;
        (self.end, self.size, self.check) = (0, 0, Xxh32::new());
        if is_skipped(magic) {
            let mut left = self.number()? as usize;
            while left != 0 {
                let n = self.portion()?.len().min(left);
                if n == 0 {
                    return Err(Fault::Damaged);
                }
                self.at += n;
                left -= n;
            }
            return Ok(());
        }
        if magic == OLD_FRAME {
            let (linked, checks_blocks, checks_all) = (false, false, false);
            self.frame = Some(Frame { old: true, linked, checks_blocks, checks_all, most: 8 << 20, size: None });
            return Ok(());
        }
        if magic != FRAME {
            return Err(Fault::Damaged);
        }
        let [flags, sizes] = self.bytes()?;
        let has = |bit: u8| flags & bit != 0;
        // version 1, and nothing in the bits that mean nothing yet
        if flags >> 6 != 1 || has(2) || sizes & 0x8f != 0 || sizes >> 4 < 4 {
            return Err(Fault::Damaged);
        }
        let mut head = vec![flags, sizes];
        let size = if has(8) { Some(self.bytes::<8>()?) } else { None };
        head.extend(size.into_iter().flatten());
        if has(1) {
            head.extend(self.bytes::<4>()?);
        }
        let [said] = self.bytes()?;
        if said != (xxh32(&head) >> 8) as u8 {
            return Err(Fault::Damaged);
        }
        if has(1) {
            let detail = "This file can only be unpacked with the dictionary that it was packed with.";
            return Err(Error::new(Errc::Unsupported, detail, "").into());
        }
        self.frame = Some(Frame {
            old: false,
            linked: !has(0x20),
            checks_blocks: has(0x10),
            checks_all: has(4),
            most: 1 << (2 * (sizes >> 4) + 8),
            size: size.map(u64::from_le_bytes),
        });
        Ok(())
    }
    /// Unpacks the next block of the frame. Returns where it is in `out`, or nothing at the end of the frame.
    fn next_block(&mut self, f: Frame) -> Res<Range<usize>> {
        const AS_IT_IS: u32 = 1 << 31;
        let head = if f.old { self.number_if_any()? } else { Some(self.number()?) };
        let is_magic = |head: u32| matches!(head, FRAME | OLD_FRAME) || is_skipped(head);
        let end = match head {
            None => true,
            Some(head) if f.old && is_magic(head) => {
                // these have no end of their own
                self.frame = None;
                self.begin_with(head)?;
                return Ok(0..0);
            }
            // the scripts of the Linux kernel write behind it how large it was
            Some(head) if f.old => head == self.size as u32 && self.portion()?.is_empty(),
            Some(head) => head == 0,
        };
        let Some(head) = head.filter(|_| !end) else {
            let fits = f.size.is_none_or(|size| size == self.size);
            if !fits || (f.checks_all && self.number()? != self.check.end()) {
                return Err(Fault::Damaged);
            }
            self.frame = None;
            return Ok(0..0);
        };
        let as_it_is = !f.old && head & AS_IT_IS != 0;
        let n = (if f.old { head } else { head & !AS_IT_IS }) as usize;
        // what gets larger is stored as it is, only the old kind knows nothing of that
        if n > if f.old { f.most + f.most / 255 + 16 } else { f.most } {
            return Err(Fault::Damaged);
        }
        let mut block = core::mem::take(&mut self.block);
        block.resize(n);
        let there = self.read(&mut block)?;
        self.block = block;
        if there != n || (f.checks_blocks && self.number()? != xxh32(&self.block)) {
            return Err(Fault::Damaged);
        }
        // small blocks move what came before them out of the way once in a while, and not every time
        const ROOM: usize = 1 << 20;
        let room = WINDOW + f.most.max(ROOM);
        if self.out.len() < room {
            debug_assert!(self.end == 0);
            self.out.resize(room);
        }
        if !f.linked {
            self.end = 0;
        } else if self.end + f.most > room {
            self.out.copy_within(self.end - WINDOW..self.end, 0);
            self.end = WINDOW;
        }
        let begin = self.end;
        if as_it_is {
            self.out[begin..begin + n].copy_from_slice(&self.block);
            self.end = begin + n;
        } else {
            self.block.clear_slack();
            let end = unsafe { unpack(&self.block, self.out.mut_ptr(), begin, begin + f.most) };
            self.end = end.ok_or(Fault::Damaged)?;
        }
        let part = begin..self.end;
        self.size += part.len() as u64;
        if f.checks_all {
            self.check.add(&self.out[part.clone()]);
        }
        Ok(part)
    }
}
impl<P: Portions> Unpacker for Lz4<P> {
    fn next(&mut self) -> Res<&[u8]> {
        loop {
            let Some(frame) = self.frame else {
                if self.begin()? {
                    continue;
                }
                return Ok(&[]);
            };
            let part = self.next_block(frame)?;
            if !part.is_empty() {
                return Ok(&self.out[part]);
            }
        }
    }
}

/// 16 bytes of something that repeats itself after so many: which of the first ones each of them is.
static EACH: [[u8; 16]; 16] = {
    let mut t = [[0; 16]; 16];
    let mut n = 1;
    while n < 16 {
        let mut i = 0;
        while i < 16 {
            t[n][i] = (i % n) as u8;
            i += 1;
        }
        n += 1;
    }
    t
};

/// Unpacks a block behind the first `at` bytes of `out`, which it may copy from. Returns where it ends, or None if it makes no sense or would go on beyond `most`.
///
/// # Safety
/// `block` and the first `most` bytes of `out` have `SLACK` more behind them.
unsafe fn unpack(block: &[u8], out: *mut u8, mut at: usize, most: usize) -> Option<usize> {
    let mut from = block.as_ptr();
    let end = from.add(block.len());
    let left = |from: *const u8| end.offset_from(from) as usize;
    // 15 in four bits: more follows, up to the first byte that is not 255
    let long = |from: &mut *const u8| {
        let mut n = 15;
        while *from != end {
            let more = usize::from(**from);
            *from = from.add(1);
            n += more;
            if more != 255 {
                return Some(n);
            }
        }
        None
    };
    while from != end {
        let token = usize::from(*from);
        from = from.add(1);
        let mut n = token >> 4;
        if unlikely(n == 15) {
            n = long(&mut from)?;
        }
        if unlikely(n > left(from) || n > most - at) {
            return None;
        }
        let to = out.add(at);
        store(to, load::<__m128i>(from));
        let mut k = 16;
        while unlikely(k < n) {
            store(to.add(k), load::<__m256i>(from.add(k)));
            k += 32;
        }
        (from, at) = (from.add(n), at + n);
        if unlikely(left(from) < 2) {
            // the last ones have no copy behind them
            return (from == end).then_some(at);
        }
        let back = usize::from(load::<u16>(from));
        from = from.add(2);
        let mut n = token & 15;
        if unlikely(n == 15) {
            n = long(&mut from)?;
        }
        n += 4;
        if unlikely(back.wrapping_sub(1) >= at || n > most - at) {
            return None;
        }
        let to = out.add(at);
        let there = to.sub(back);
        if likely(back >= 16) {
            store(to, load::<__m128i>(there));
            let mut k = 16;
            while k < n {
                store(to.add(k), load::<__m128i>(there.add(k)));
                k += 16;
            }
        } else {
            // whatever is copied has to be there: as many whole repeats as fit into 16 bytes, again and again
            let same = _mm_shuffle_epi8(load(there), load(EACH[back].as_ptr()));
            let step = 16 - 16 % back;
            let mut k = 0;
            while k < n {
                store(to.add(k), same);
                k += step;
            }
        }
        at += n;
    }
    None
}

/// The checksum, bit by bit.
struct Xxh32 {
    lanes: [u32; 4],
    /// What does not fill all lanes yet.
    rest: [u8; 16],
    size: u64,
}
fn xxh32(data: &[u8]) -> u32 {
    let mut x = Xxh32::new();
    x.add(data);
    x.end()
}
impl Xxh32 {
    const P1: u32 = 0x9e37_79b1;
    const P2: u32 = 0x85eb_ca77;
    const P3: u32 = 0xc2b2_ae3d;
    const P4: u32 = 0x27d4_eb2f;
    const P5: u32 = 0x1656_67b1;
    fn new() -> Self {
        let lanes = [Self::P1.wrapping_add(Self::P2), Self::P2, 0, Self::P1.wrapping_neg()];
        Self { lanes, rest: [0; 16], size: 0 }
    }
    fn all_lanes(lanes: &mut [u32; 4], data: &[[u8; 16]]) {
        let mut now = *lanes;
        for x in data {
            for (lane, x) in now.iter_mut().zip(x.as_chunks::<4>().0) {
                let sum = lane.wrapping_add(u32::from_le_bytes(*x).wrapping_mul(Self::P2));
                *lane = sum.rotate_left(13).wrapping_mul(Self::P1);
            }
        }
        *lanes = now;
    }
    fn add(&mut self, mut data: &[u8]) {
        let there = (self.size % 16) as usize;
        self.size += data.len() as u64;
        if there != 0 {
            let front = data.split_off(..data.len().min(16 - there)).unwrap();
            self.rest[there..there + front.len()].copy_from_slice(front);
            if there + front.len() < 16 {
                return;
            }
            Self::all_lanes(&mut self.lanes, &[self.rest]);
        }
        let (whole, rest) = data.as_chunks::<16>();
        Self::all_lanes(&mut self.lanes, whole);
        self.rest[..rest.len()].copy_from_slice(rest);
    }
    fn end(&self) -> u32 {
        let mut h = Self::P5;
        if self.size >= 16 {
            let turned = self.lanes.iter().zip([1, 7, 12, 18]).map(|(lane, by)| lane.rotate_left(by));
            h = turned.fold(0, u32::wrapping_add);
        }
        h = h.wrapping_add(self.size as u32);
        let (words, rest) = self.rest[..(self.size % 16) as usize].as_chunks::<4>();
        for x in words {
            h = h.wrapping_add(u32::from_le_bytes(*x).wrapping_mul(Self::P3)).rotate_left(17).wrapping_mul(Self::P4);
        }
        for x in rest {
            h = h.wrapping_add(u32::from(*x).wrapping_mul(Self::P5)).rotate_left(11).wrapping_mul(Self::P1);
        }
        h = (h ^ h >> 15).wrapping_mul(Self::P2);
        h = (h ^ h >> 13).wrapping_mul(Self::P3);
        h ^ h >> 16
    }
}
