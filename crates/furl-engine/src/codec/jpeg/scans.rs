//! Pictures whose coefficients come in several scans: progressive ones, where every scan makes all of it a little better, and those that
//! have one scan for every component. All of them are read into memory, and all scans are written from there again.
use core::ops::Range;

use super::bits::{BitReader, BitWriter, Block, MOST_BITS, MOST_DC, Plain, Reading, Writing};
use super::head::{Band, Codes, Head, MAX_COMPONENTS, Scan};
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::pool::cancel_point;
use crate::base::{Buffer, unlikely};

/// A picture needs 128 bytes of memory for every block, whatever it takes in the file.
pub const MOST_BLOCKS: usize = 1 << 19;
/// Such pictures have about ten. For every one all blocks have to be looked at, whatever it brings.
const MOST_SCANS: usize = 100;
const MOST_VISITS: usize = 1 << 24;

/// All coefficients of a picture, component after component.
#[derive(Default)]
pub struct Planes {
    pub all: Buffer<[i16; 64]>,
    pub of: [Plane; MAX_COMPONENTS],
}
#[derive(Clone, Copy, Default)]
pub struct Plane {
    pub at: usize,
    /// Blocks in a row and rows, with those that only fill up units.
    pub across: usize,
    pub down: usize,
}
impl Planes {
    /// Everything zero. False if it is too large.
    pub fn begin(&mut self, head: &Head) -> bool {
        let (units, rows) = head.units(None);
        let mut at = 0;
        for (p, c) in self.of.iter_mut().zip(&head.components) {
            let (wide, high) = if head.components.len() == 1 { (1, 1) } else { (c.wide.into(), c.high.into()) };
            // one component alone has units of one block
            let (units, rows) = if head.components.len() == 1 { head.units(Some(0)) } else { (units, rows) };
            *p = Plane { at, across: units as usize * wide, down: rows as usize * high };
            at += p.across * p.down;
        }
        if at > MOST_BLOCKS {
            return false;
        }
        self.all.resize(at);
        self.all.fill_with_zeros();
        true
    }
}

/// What it takes to write all scans again besides the coefficients.
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Scans {
    pub first: Scan,
    /// Heads of the others, as they are in the file.
    heads: Vec<Vec<u8>>,
    /// How the last byte before marks and at the end of each is filled up.
    ones: Vec<bool>,
}
impl Scans {
    pub fn write(&self, w: &mut ByteWriter) {
        w.number(self.ones.len() as u64);
        w.byte(self.first.components.iter().fold(0, |all, c| all | 1 << c));
        let b = self.first.band;
        [b.first, b.last, b.low, b.high].iter().for_each(|x| w.byte((*x).into()));
        self.heads.iter().for_each(|h| w.sized(h));
        self.ones.iter().for_each(|x| w.byte((*x).into()));
    }
    pub fn read(r: &mut ByteReader) -> Option<Self> {
        let count = r.number_up_to(MOST_SCANS as u64) as usize;
        let components = r.byte();
        let band = Band { first: r.byte(), last: r.byte(), low: r.byte(), high: r.byte() };
        let first = Scan { components: (0..8).filter(|i| components >> i & 1 != 0).collect(), band };
        let mut heads: Vec<Vec<u8>> = Vec::new();
        for _ in 1..count {
            heads.add(heap::copy_of(r.sized()));
        }
        let ones = (0..count).map(|_| r.byte() & 1 != 0).collect();
        (r.ok() && count != 0).then_some(Self { first, heads, ones })
    }
}

/// One of them on its way.
struct Course<'a> {
    head: &'a Head,
    scan: &'a Scan,
    /// Blocks of a unit, and units.
    across: usize,
    down: usize,
}
impl<'a> Course<'a> {
    /// None if it cannot be right: `head.scan()` has looked at the rest.
    fn new(head: &'a Head, scan: &'a Scan) -> Option<Self> {
        let c = &scan.components[..];
        if c.is_empty() || c.iter().any(|i| usize::from(*i) >= head.components.len()) {
            return None;
        }
        let b = scan.band;
        let good = b.first <= b.last && b.last < 64 && b.low < 14 && (b.high == 0 || b.high == b.low + 1);
        let plain = b == Band { first: 0, last: 63, high: 0, low: 0 };
        let partly = (b.first == 0 && b.last == 0) || (b.first != 0 && c.len() == 1);
        if !good || !(if head.progressive { partly } else { plain }) {
            return None;
        }
        let (across, down) = head.units((c.len() == 1).then(|| c[0].into()));
        Some(Self { head, scan, across: across as usize, down: down as usize })
    }
    fn units(&self) -> usize {
        self.across * self.down
    }
    /// Calls f(component, number of the block among all) for the blocks of a unit.
    #[inline(always)]
    fn each(&self, planes: &[Plane; MAX_COMPONENTS], unit: usize, mut f: impl FnMut(usize, usize) -> bool) -> bool {
        let (x, y) = (unit % self.across, unit / self.across);
        if let [c] = self.scan.components[..] {
            let p = &planes[usize::from(c) & 3];
            return f(usize::from(c) & 3, p.at + y * p.across + x);
        }
        for &c in &self.scan.components {
            let c = usize::from(c) & 3;
            let (p, own) = (&planes[c], &self.head.components[c]);
            let (wide, high) = (usize::from(own.wide), usize::from(own.high));
            for v in 0..high {
                for h in 0..wide {
                    if !f(c, p.at + (y * high + v) * p.across + x * wide + h) {
                        return false;
                    }
                }
            }
        }
        true
    }
}

// ---- reading

/// Reads a scan into `planes`. Returns how its last bytes are filled up. None if something is wrong with it.
fn read(course: &Course, plain: &Plain, planes: &mut Planes) -> Option<bool> {
    let Course { head, scan, .. } = course;
    let Planes { all, of } = planes;
    let band = scan.band;
    let codes = |all: &[Codes; 4]| all.iter().map(Reading::new).collect::<Vec<_>>();
    let (dc, ac) = (codes(&head.dc), codes(&head.ac));
    let mut r = unsafe { BitReader::new(&plain.bytes, 0) };
    let mut marks = plain.marks.iter();
    let mut before = [0i32; MAX_COMPONENTS];
    let mut run = 0u32;
    let mut pad = 2;
    let units = course.units();
    for unit in 0..units {
        if unlikely(unit % 1024 == 0) {
            cancel_point();
        }
        let good = course.each(of, unit, |c, i| {
            let own = &head.components[c];
            let (dc, ac) = (&dc[usize::from(own.dc) & 3], &ac[usize::from(own.ac) & 3]);
            let b = &mut all[i];
            let done = if !head.progressive {
                let mut whole = Block::EMPTY;
                r.block(dc, ac, &mut whole).and_then(|step| {
                    before[c] += step;
                    whole.at[0] = before[c] as i16;
                    *b = whole.at;
                    (before[c].abs() <= MOST_DC).then_some(())
                })
            } else if band.first == 0 {
                if band.high == 0 {
                    r.dc(dc).and_then(|step| {
                        before[c] += step;
                        b[0] = (before[c] << band.low) as i16;
                        ((before[c] << band.low).abs() <= MOST_DC).then_some(())
                    })
                } else {
                    b[0] |= (r.take(1) << band.low) as i16;
                    Some(())
                }
            } else if band.high == 0 {
                first_bits(&mut r, ac, band, &mut run, b)
            } else {
                more_bits(&mut r, ac, band, &mut run, b)
            };
            done.is_some()
        });
        if !good || !r.is_inside() {
            return None;
        }
        let is_last = unit + 1 == units;
        if is_last || (head.restart != 0 && (unit + 1).is_multiple_of(head.restart as usize)) {
            let x = r.align()?;
            if run != 0 || (x != 2 && pad != 2 && pad != x) {
                return None;
            }
            pad = if x != 2 { x } else { pad };
            before = [0; MAX_COMPONENTS];
            if !is_last && r.at != 8 * u64::from(*marks.next()?) {
                return None;
            }
        }
    }
    (r.at == 8 * plain.bytes.len() as u64).then_some(pad != 0)
}
/// The upper bits of the coefficients of a band.
fn first_bits(r: &mut BitReader, codes: &Reading, band: Band, run: &mut u32, b: &mut [i16; 64]) -> Option<()> {
    if *run != 0 {
        *run -= 1;
        return Some(());
    }
    let mut k = u32::from(band.first);
    while k <= band.last.into() {
        let (zeros, size) = r.pair(codes)?;
        if size != 0 {
            k += zeros;
            if k > band.last.into() || size + u32::from(band.low) > MOST_BITS {
                return None;
            }
            b[k as usize & 63] = (r.number(size) << band.low) as i16;
            k += 1;
        } else if zeros == 15 {
            k += 16;
        } else {
            // so many blocks end here, this one among them
            *run = (1 << zeros | r.take(zeros)) - 1;
            break;
        }
    }
    Some(())
}
/// One more bit of all that are not zero, and those that begin with this bit.
fn more_bits(r: &mut BitReader, codes: &Reading, band: Band, run: &mut u32, b: &mut [i16; 64]) -> Option<()> {
    let bit = 1i16 << band.low;
    let mut k = u32::from(band.first);
    let last = u32::from(band.last);
    let more = |r: &mut BitReader, x: &mut i16| {
        if r.take(1) != 0 {
            *x += if *x < 0 { -bit } else { bit };
        }
    };
    if *run == 0 {
        while k <= last {
            let (mut zeros, size) = r.pair(codes)?;
            let mut new = 0;
            if size != 0 {
                if size != 1 {
                    return None;
                }
                new = if r.take(1) != 0 { bit } else { -bit };
            } else if zeros != 15 {
                *run = 1 << zeros | r.take(zeros);
                break;
            }
            // over so many that stay zero, and all others in between
            while k <= last {
                let x = &mut b[k as usize & 63];
                if *x != 0 {
                    more(r, x);
                } else {
                    if zeros == 0 {
                        break;
                    }
                    zeros -= 1;
                }
                k += 1;
            }
            if new != 0 {
                if k > last {
                    return None;
                }
                b[k as usize & 63] = new;
            }
            k += 1;
        }
    }
    if *run != 0 {
        while k <= last {
            let x = &mut b[k as usize & 63];
            if *x != 0 {
                more(r, x);
            }
            k += 1;
        }
        *run -= 1;
    }
    Some(())
}

// ---- writing

/// Bits of numbers that are not zero any more wait until it is known behind which code they have to go.
struct Waiting {
    /// Blocks that have ended without a code for that so far.
    run: u32,
    bits: [u8; 1024],
    count: usize,
}
impl Waiting {
    /// So many at most, as libjpeg does it.
    const MOST: usize = 937;
    const LONGEST: u32 = 0x7fff;
    fn put(&self, w: &mut BitWriter, bits: Range<usize>) -> bool {
        self.bits[bits].iter().all(|b| w.bits((*b).into(), 1))
    }
    /// Writes down how many have ended. The first `own` bits are theirs, any others stay.
    fn end_run(&mut self, w: &mut BitWriter, codes: &Writing, own: usize) -> bool {
        if self.run == 0 {
            return true;
        }
        let n = 31 - self.run.leading_zeros();
        let good = w.symbol(codes, n << 4) && w.bits(self.run & ((1 << n) - 1), n) && self.put(w, 0..own);
        self.run = 0;
        good
    }
    /// All of them.
    fn end(&mut self, w: &mut BitWriter, codes: &Writing) -> bool {
        let own = core::mem::take(&mut self.count);
        self.end_run(w, codes, own)
    }
}

/// Writes a scan again. False if there is no room for it.
fn write(course: &Course, ones: bool, planes: &Planes, w: &mut BitWriter) -> bool {
    let Course { head, scan, .. } = course;
    let band = scan.band;
    let codes = |all: &[Codes; 4]| all.iter().map(Writing::new).collect::<Vec<_>>();
    let (dc, ac) = (codes(&head.dc), codes(&head.ac));
    let mut before = [0i32; MAX_COMPONENTS];
    let mut waiting = Waiting { run: 0, bits: [0; 1024], count: 0 };
    let ends = &ac[usize::from(head.components[usize::from(scan.components[0]) & 3].ac) & 3];
    let units = course.units();
    let mut mark = 0;
    for unit in 0..units {
        if unlikely(unit % 1024 == 0) {
            cancel_point();
        }
        let good = course.each(&planes.of, unit, |c, i| {
            let own = &head.components[c];
            let (dc, ac) = (&dc[usize::from(own.dc) & 3], &ac[usize::from(own.ac) & 3]);
            let b = &planes.all[i];
            if !head.progressive {
                let whole = Block::of(b);
                let step = i32::from(b[0]) - core::mem::replace(&mut before[c], b[0].into());
                w.block(step, &whole, dc, ac)
            } else if band.first == 0 {
                let now = i32::from(b[0]) >> band.low;
                if band.high == 0 {
                    w.dc(now - core::mem::replace(&mut before[c], now), dc)
                } else {
                    w.bits(now as u32 & 1, 1)
                }
            } else if band.high == 0 {
                write_first(w, ac, band, &mut waiting, b)
            } else {
                write_more(w, ac, band, &mut waiting, b)
            }
        });
        if !good {
            return false;
        }
        let is_last = unit + 1 == units;
        if is_last || (head.restart != 0 && (unit + 1).is_multiple_of(head.restart as usize)) {
            if !waiting.end(w, ends) || !w.align(ones, (!is_last).then_some(mark)) {
                return false;
            }
            mark = (mark + 1) & 7;
            before = [0; MAX_COMPONENTS];
        }
    }
    true
}
fn write_first(w: &mut BitWriter, codes: &Writing, band: Band, waiting: &mut Waiting, b: &[i16; 64]) -> bool {
    let mut zeros = 0;
    for k in band.first..=band.last {
        let v = i32::from(b[usize::from(k) & 63]);
        let size = v.unsigned_abs() >> band.low;
        if size == 0 {
            zeros += 1;
            continue;
        }
        let mut good = waiting.end(w, codes);
        while zeros > 15 {
            good &= w.symbol(codes, 0xf0);
            zeros -= 16;
        }
        let n = 32 - size.leading_zeros();
        let bits = if v < 0 { !size } else { size } & ((1 << n) - 1);
        if !good || n > 15 || !w.symbol(codes, zeros << 4 | n) || !w.bits(bits, n) {
            return false;
        }
        zeros = 0;
    }
    if zeros != 0 {
        waiting.run += 1;
        if waiting.run == Waiting::LONGEST {
            return waiting.end(w, codes);
        }
    }
    true
}
fn write_more(w: &mut BitWriter, codes: &Writing, band: Band, waiting: &mut Waiting, b: &[i16; 64]) -> bool {
    let size = |k: u8| i32::from(b[usize::from(k) & 63]).unsigned_abs() >> band.low;
    // the last one that begins with this bit
    let last = (band.first..=band.last).rev().find(|k| size(*k) == 1).unwrap_or(0);
    let mut zeros = 0;
    // where the bits begin that belong to this block
    let mut from = waiting.count;
    for k in band.first..=band.last {
        let s = size(k);
        if s == 0 {
            zeros += 1;
            continue;
        }
        while zeros > 15 && k <= last {
            if !waiting.end_run(w, codes, from) || !w.symbol(codes, 0xf0) || !waiting.put(w, from..waiting.count) {
                return false;
            }
            (from, waiting.count) = (0, 0);
            zeros -= 16;
        }
        if s > 1 {
            waiting.bits[waiting.count & 1023] = (s & 1) as u8;
            waiting.count += 1;
            continue;
        }
        let good = waiting.end_run(w, codes, from)
            && w.symbol(codes, zeros << 4 | 1)
            && w.bits(u32::from(b[usize::from(k) & 63] > 0), 1)
            && waiting.put(w, from..waiting.count);
        if !good {
            return false;
        }
        (from, waiting.count, zeros) = (0, 0, 0);
    }
    if zeros != 0 || waiting.count > from {
        waiting.run += 1;
        if waiting.run == Waiting::LONGEST || waiting.count > Waiting::MOST {
            return waiting.end(w, codes);
        }
    }
    true
}

// ---- all of them

/// Reads all scans from `begin` on, where the data of the first one lies, as far as they can be made again. Returns the bytes that they take
/// from there on.
pub fn read_all(
    head: &Head, first: Scan, file: &[u8], begin: usize, planes: &mut Planes, plain: &mut Plain, again: &mut Buffer<u8>,
) -> Option<(Scans, Range<usize>)> {
    if !planes.begin(head) {
        return None;
    }
    let mut out = Scans { first, ..Default::default() };
    // where the data of all good ones lies
    let mut places: Vec<Range<usize>> = Vec::new();
    let most = MOST_SCANS.min(MOST_VISITS / planes.all.len().max(1));
    let mut is_spoiled = false;
    let (mut now, mut scan, mut at) = (head.clone(), out.first.clone(), begin);
    while places.len() < most {
        let n = plain.read(&file[at..], 0);
        let Some(course) = Course::new(&now, &scan) else { break };
        again.resize(n);
        let good = read(&course, plain, planes).filter(|ones| {
            let mut w = unsafe { BitWriter::new(again.as_mut_ptr_range(), 0, 0) };
            write(&course, *ones, planes, &mut w) && w.stop() && w.is_done() && again[..] == file[at..at + n]
        });
        let Some(ones) = good else {
            // it may have left something behind, so those before it have to come once more
            is_spoiled = true;
            break;
        };
        if let Some(last) = places.last() {
            out.heads.add(heap::copy_of(&file[last.end..at]));
        }
        out.ones.add(ones);
        places.add(at..at + n);
        let mut next = now.clone();
        let Some((other, from)) = next.read(file, at + n) else { break };
        (now, scan, at) = (next, other, from);
    }
    let end = places.last()?.end;
    if !is_spoiled {
        return Some((out, begin..end));
    }
    planes.begin(head);
    let first = Scans { first: out.first, ..Default::default() };
    read_so_many(head, first, file, begin, planes, plain, places.len())
}
/// The first `count` of them, which are known to be good.
fn read_so_many(
    head: &Head, mut out: Scans, file: &[u8], begin: usize, planes: &mut Planes, plain: &mut Plain, count: usize,
) -> Option<(Scans, Range<usize>)> {
    let (mut now, mut scan, mut at) = (head.clone(), out.first.clone(), begin);
    for i in 0..count {
        let n = plain.read(&file[at..], 0);
        out.ones.add(read(&Course::new(&now, &scan)?, plain, planes)?);
        if i + 1 == count {
            return Some((out, begin..at + n));
        }
        let (other, from) = now.read(file, at + n)?;
        out.heads.add(heap::copy_of(&file[at + n..from]));
        (scan, at) = (other, from);
    }
    None
}

/// Writes all scans with their heads again, behind each other.
pub fn write_all(head: &Head, scans: &Scans, planes: &Planes, w: &mut BitWriter) -> bool {
    let (mut head, mut scan) = (head.clone(), scans.first.clone());
    for (i, ones) in scans.ones.iter().enumerate() {
        if i != 0 {
            let own = &scans.heads[i - 1];
            let Some((next, end)) = head.read(own, 0) else { return false };
            if end != own.len() || !w.bytes(own) {
                return false;
            }
            scan = next;
        }
        let known = |all: &[Codes; 4], i: u8| !all[usize::from(i) & 3].is_empty();
        let used = scan.components.iter().all(|c| {
            let c = head.components.get(usize::from(*c));
            c.is_some_and(|c| {
                (scan.band.first != 0 || scan.band.high != 0 || known(&head.dc, c.dc))
                    && (scan.band.last == 0 || known(&head.ac, c.ac))
            })
        });
        let Some(course) = Course::new(&head, &scan) else { return false };
        if !used || !write(&course, *ones, planes, w) {
            return false;
        }
    }
    true
}
