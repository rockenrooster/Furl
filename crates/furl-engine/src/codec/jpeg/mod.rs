//! Photographs. What a JPEG file has behind its head are coefficients of blocks of 8 x 8 dots in a simple Huffman code. Here they get
//! models that know their neighbours, and in the end the very same Huffman code is made of them again.
//!
//! A picture is cut into parts, each some rows of units, that know nothing of each other. If it comes in several scans it has to stay in one
//! piece, see `scans`.
pub mod bits;
pub mod head;
mod model;
pub mod scans;

use core::ops::Range;

use bits::{BitReader, BitWriter, Block, MOST_DC, Plain, Reading, Writing};
use head::{Head, MAX_COMPONENTS};
use model::{Around, Beside, Coder, Cursor, Giving, Near, Scales, Taking};
use scans::{Planes, Scans};

use super::cdf::{Coded, Collector, RansReader};
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::pool::cancel_point;
use crate::base::{Buffer, SLACK};

/// All parts that are coded one after the other, in bytes.
pub const MAX_BLOCK: usize = 16 << 20;

/// Scratch memory, reusable between calls.
#[derive(Default)]
pub struct Workspace {
    plain: Plain,
    memory: model::Memory,
    near: Buffer<Near>,
    coded: Buffer<Coded>,
    stream: Buffer<u8>,
    again: Buffer<u8>,
    planes: Planes,
}

/// Rows of units that are coded together, and what is known where they begin.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Part {
    pub row: u32,
    pub rows: u32,
    /// How many bits of the first byte belong to what comes before, and these.
    pub skip: u8,
    pub bits: u8,
    /// Means of the last blocks before.
    pub dc: [i16; MAX_COMPONENTS],
    /// Nothing of the scan comes behind it, so the last byte is filled up.
    pub last: bool,
    /// With ones, as the standard wants it, and as before marks.
    pub ones: bool,
    /// The mark for the end of the picture follows.
    pub end: bool,
    /// So many bytes that have nothing to do with the picture come behind it, 15 at most.
    pub more: u8,
    /// Only for packing: the first byte of what comes next, as the last bits of this part may lie in there.
    pub next: u8,
}
const END: [u8; 2] = [0xff, 0xd9];
impl Part {
    fn write(&self, components: usize, w: &mut ByteWriter) {
        let flags = [self.last, self.ones, self.end].iter().rev().fold(0, |all, f| all << 1 | u32::from(*f));
        w.byte(flags | u32::from(self.skip) << 3 | u32::from(self.more != 0) << 6);
        if self.more != 0 {
            w.byte(self.more.into());
        }
        w.number(self.row.into());
        w.number(self.rows.into());
        if self.skip != 0 {
            w.byte(self.bits.into());
        }
        self.dc[..components].iter().for_each(|dc| w.number_signed((*dc).into()));
    }
    fn read(components: usize, r: &mut ByteReader) -> Option<Self> {
        let x = r.byte();
        let mut p =
            Self { last: x & 1 != 0, ones: x & 2 != 0, end: x & 4 != 0, skip: x >> 3 & 7, ..Default::default() };
        if x & 64 != 0 {
            p.more = r.byte();
        }
        p.row = r.number_up_to(1 << 16) as u32;
        p.rows = r.number_up_to(1 << 16) as u32;
        if p.skip != 0 {
            p.bits = r.byte();
        }
        for dc in &mut p.dc[..components] {
            let v = r.number_signed();
            if v.abs() > MOST_DC.into() {
                return None;
            }
            *dc = v as i16;
        }
        (r.ok() && x < 128 && p.rows != 0 && p.more < 16 && u32::from(p.bits) < 1 << p.skip).then_some(p)
    }
}

/// So many symbols are coded before the coder starts again.
const SEGMENT: usize = 48 * 1024;
/// More than a unit can take: ten blocks with at most three symbols for a coefficient and some around it.
const UNIT_ROOM: usize = 10 * (64 * 3 + 16);

/// Which blocks a component has.
#[derive(Clone, Copy, Default)]
struct Layout {
    wide: usize,
    high: usize,
    across: usize,
    /// Where its lowest row of blocks so far lies in `near`.
    at: usize,
}
fn layouts(head: &Head, units: usize) -> ([Layout; MAX_COMPONENTS], usize) {
    let mut all = [Layout::default(); MAX_COMPONENTS];
    let mut at = 0;
    let alone = head.components.len() == 1;
    for (l, c) in all.iter_mut().zip(&head.components) {
        let (wide, high) = if alone { (1, 1) } else { (c.wide.into(), c.high.into()) };
        *l = Layout { wide, high, across: units * wide, at };
        at += l.across + 1;
    }
    (all, at)
}

/// The coder of one of the two directions, which starts anew now and then.
trait Flow {
    type Io: Cursor;
    /// None if there is nothing more.
    unsafe fn begin(&mut self) -> Option<Self::Io>;
    unsafe fn end(&mut self, io: Self::Io) -> bool;
    /// How many symbols there have been since it began.
    fn count(io: &Self::Io) -> usize;
}
/// Where the blocks of a part come from, or where they go.
trait Side {
    /// Before a block is coded, and afterwards. `at`: its row, counted from the beginning of the part, and its place in there.
    unsafe fn bring(&mut self, component: usize, at: (usize, usize), b: &mut Block) -> bool;
    unsafe fn take(&mut self, component: usize, at: (usize, usize), b: &mut Block) -> bool;
    /// After a unit.
    unsafe fn unit(&mut self, number: u64, is_last: bool) -> bool;
}

/// Goes through all units of a part.
unsafe fn run<F: Flow, S: Side>(
    flow: &mut F, io: &mut F::Io, side: &mut S, coder: &mut Coder, head: &Head, part: &Part, near: &mut Buffer<Near>,
) -> bool {
    let units = head.across() as usize;
    let (layouts, room) = layouts(head, units);
    near.resize(room);
    near.fill(Near::NOTHING);
    let near = near.mut_ptr();
    let count = head.components.len();
    let scales: Vec<Scales> =
        head.components.iter().map(|c| Scales::new(&head.steps[usize::from(c.steps) & 3].unwrap_or([1; 64]))).collect();
    coder.next_part();
    let nothing = Near::NOTHING;
    let mut b = Block::EMPTY;
    let all = u64::from(part.row + part.rows) * units as u64;
    // the blocks of this unit and of the one before, whose lowest row waits until nobody needs what lies there any more
    let mut both = [[[[Near::NOTHING; 4]; 4]; MAX_COMPONENTS]; 2];
    for row in 0..part.rows as usize {
        cancel_point();
        let mut beside = [[Beside::NOTHING; 4]; MAX_COMPONENTS];
        for x in 0..units {
            let [even, odd] = &mut both;
            let (now, before) = if x % 2 == 0 { (even, odd) } else { (odd, even) };
            let mut first_last = 0;
            for c in 0..count {
                let l = &layouts[c];
                for v in 0..l.high {
                    for h in 0..l.wide {
                        let at = x * l.wide + h;
                        let place = (row * l.high + v, at);
                        if !side.bring(c, place, &mut b) {
                            return false;
                        }
                        let (has_left, has_above) = (at != 0, row != 0 || v != 0);
                        // the next unit is not there yet
                        let has_right = has_above && at + 1 < l.across && (v == 0 || h + 1 < l.wide);
                        let [earlier, own] = now.get_disjoint_unchecked_mut([
                            c.saturating_sub(1),
                            if c == 0 { MAX_COMPONENTS - 1 } else { c },
                        ]);
                        // of the first component there is only its own
                        let (other, own) = if c == 0 { (None, earlier) } else { (Some(&*earlier), own) };
                        let other =
                            other.filter(|_| layouts[c - 1].across == l.across && layouts[c - 1].high == l.high);
                        let (above, own) = own.split_at_mut_unchecked(v);
                        let (left, own) = own[0].split_at_mut_unchecked(h);
                        let line = near.add(l.at + at);
                        let up = above.last();
                        let around = Around {
                            left: match left.last() {
                                Some(left) => left,
                                None if has_left => &before[c][v][l.wide - 1],
                                None => &nothing,
                            },
                            above: match up {
                                Some(up) => &up[h],
                                None if has_above => &*line,
                                None => &nothing,
                            },
                            above_left: match up {
                                _ if !has_left || !has_above => &nothing,
                                None => &*line.sub(1),
                                Some(up) if h != 0 => &up[h - 1],
                                Some(_) => &before[c][v - 1][l.wide - 1],
                            },
                            above_right: match up {
                                _ if !has_right => &nothing,
                                None => &*line.add(1),
                                Some(up) => &up[h + 1],
                            },
                            beside: &beside[c][v],
                            has_left,
                            has_above,
                            has_above_right: has_right,
                            other: other.map_or(&nothing, |o| &o[v][h]),
                            first_last,
                            component: c.min(2),
                        };
                        let mut next = Beside::NOTHING;
                        let own = &mut own[0];
                        if !coder.block(io, &scales[c], own, &mut next, &around, &mut b) {
                            return false;
                        }
                        if c == 0 {
                            first_last = own.last.into();
                        }
                        beside[c][v] = next;
                        if !side.take(c, place, &mut b) {
                            return false;
                        }
                    }
                }
            }
            let keep = |of: &[[[Near; 4]; 4]; MAX_COMPONENTS], x: usize| {
                for (l, of) in layouts[..count].iter().zip(of) {
                    let line = near.add(l.at + x * l.wide);
                    (0..l.wide).for_each(|h| of[l.high - 1][h].copy_to(line.add(h)));
                }
            };
            if x != 0 {
                keep(before, x - 1);
            }
            if x + 1 == units {
                keep(now, x);
            }
            let number = (u64::from(part.row) + row as u64) * units as u64 + x as u64;
            if !side.unit(number, number + 1 == all) {
                return false;
            }
            if F::count(io) >= SEGMENT {
                if !flow.end(*io) {
                    return false;
                }
                match flow.begin() {
                    Some(next) => *io = next,
                    None => return false,
                }
            }
        }
    }
    true
}
/// Which codes each component has.
fn codes_of(head: &Head) -> [(usize, usize); MAX_COMPONENTS] {
    let mut of = [(0, 0); MAX_COMPONENTS];
    head.components.iter().zip(&mut of).for_each(|(c, of)| *of = (usize::from(c.dc) & 3, usize::from(c.ac) & 3));
    of
}

// ---- packing

struct Giver<'a> {
    coded: *mut Coded,
    stream_end: *mut u8,
    out: &'a mut Vec<u8>,
}
impl Flow for Giver<'_> {
    type Io = Giving;
    unsafe fn begin(&mut self) -> Option<Giving> {
        let mut sink = Collector::default();
        sink.start(self.coded);
        Some(Giving::new(sink))
    }
    unsafe fn end(&mut self, io: Giving) -> bool {
        let mut sink = io.sink;
        let first = sink.flush(self.stream_end);
        let size = self.stream_end.offset_from(first) as usize;
        self.out.add_all(&(size as u32).to_le_bytes()[..3]);
        self.out.add_all(core::slice::from_raw_parts(first, size));
        size < 1 << 24
    }
    #[inline(always)]
    fn count(io: &Giving) -> usize {
        io.sink.len()
    }
}
struct Packing<'a> {
    source: BitReader<'a>,
    dc: Vec<Reading>,
    ac: Vec<Reading>,
    before: [i32; MAX_COMPONENTS],
    of: [(usize, usize); MAX_COMPONENTS],
    restart: u64,
    marks: &'a [u32],
    ones: bool,
    last: bool,
    /// Makes it all again at the same time, to see whether that is possible.
    again: Making,
}
impl Packing<'_> {
    fn aligned(&mut self) -> bool {
        self.source.align().is_some_and(|x| x == 2 || (x == 1) == self.ones)
    }
}
impl Side for Packing<'_> {
    #[inline(always)]
    unsafe fn bring(&mut self, c: usize, _: (usize, usize), b: &mut Block) -> bool {
        b.clear();
        let (dc, ac) = self.of[c];
        let Some(step) = self.source.block(&self.dc[dc], &self.ac[ac], b) else { return false };
        self.before[c] += step;
        b.at[0] = self.before[c] as i16;
        self.before[c].abs() <= MOST_DC
    }
    #[inline(always)]
    unsafe fn take(&mut self, c: usize, _: (usize, usize), b: &mut Block) -> bool {
        self.again.take(c, b)
    }
    #[inline(always)]
    unsafe fn unit(&mut self, number: u64, is_last: bool) -> bool {
        if !self.again.unit(number, is_last) {
            return false;
        }
        if is_last && self.last {
            return self.aligned() && self.source.is_inside();
        }
        if self.restart != 0 && (number + 1).is_multiple_of(self.restart) {
            self.before = [0; MAX_COMPONENTS];
            let Some((mark, rest)) = self.marks.split_first() else { return false };
            self.marks = rest;
            return self.aligned() && self.source.at == 8 * u64::from(*mark);
        }
        true
    }
}

/// A picture whose blocks lie in memory.
struct Held<'a> {
    planes: &'a mut Planes,
    /// Whether they come from there.
    bring: bool,
}
impl Held<'_> {
    #[inline(always)]
    fn block(&mut self, c: usize, (row, at): (usize, usize)) -> &mut [i16; 64] {
        let p = self.planes.of[c & 3];
        &mut self.planes.all[p.at + row * p.across + at]
    }
}
impl Side for Held<'_> {
    #[inline(always)]
    unsafe fn bring(&mut self, c: usize, at: (usize, usize), b: &mut Block) -> bool {
        if self.bring {
            *b = Block::of(self.block(c, at));
        }
        true
    }
    #[inline(always)]
    unsafe fn take(&mut self, c: usize, at: (usize, usize), b: &mut Block) -> bool {
        if !self.bring {
            *self.block(c, at) = b.at;
            b.clear();
        }
        true
    }
    #[inline(always)]
    unsafe fn unit(&mut self, _: u64, _: bool) -> bool {
        true
    }
}

/// Something to be coded, with its bytes: they begin with the one that has the first bit of the part, and end where the next one begins.
#[derive(Clone, Copy)]
pub struct Piece<'a> {
    pub head: &'a Head,
    pub part: Part,
    /// If the picture comes in several; then the part is all of it.
    pub scans: Option<&'a Scans>,
    pub bytes: &'a [u8],
}
/// Follows in place of a head if a picture comes in several scans.
const WITH_SCANS: u8 = 3;

/// Codes pieces one after the other, with models that know what came before. None if anything in there is not as it should be. The
/// result is all that it takes to make their bytes again.
///
/// # Safety
/// All bytes can be read `SLACK` bytes past their end.
pub unsafe fn encode(pieces: &[Piece], ws: &mut Workspace) -> Option<Vec<u8>> {
    let mut w = ByteWriter::new();
    let mut known: Option<&Head> = None;
    for Piece { head, part, scans, bytes } in pieces {
        known = if let Some(scans) = scans {
            w.byte(WITH_SCANS.into());
            head.write_short(true, &mut w);
            scans.write(&mut w);
            None
        } else {
            head.write_after(known, &mut w);
            Some(head)
        };
        part.write(head.components.len(), &mut w);
        w.bytes(&bytes[bytes.len().checked_sub(part.more.into())?..]);
    }
    let mut out = w.into_data();
    ws.coded.resize(SEGMENT + UNIT_ROOM);
    ws.stream.resize(Collector::<4>::worst_bytes(ws.coded.len()));
    let Workspace { plain, memory, near, coded, stream, again, planes } = ws;
    let mut coder = Coder::new(memory);
    let mut flow = Giver { coded: coded.mut_ptr(), stream_end: stream.mut_ptr().add(stream.len()), out: &mut out };
    let mut io = flow.begin()?;
    for Piece { head, part, scans, bytes } in pieces {
        let bytes = &bytes[..bytes.len() - usize::from(part.more)];
        let own = if part.end { bytes.strip_suffix(&END)? } else { bytes };
        if let Some(scans) = scans {
            let (found, place) = scans::read_all(head, scans.first.clone(), own, 0, planes, plain, again)?;
            let side = &mut Held { planes, bring: true };
            if found != **scans
                || place.end != own.len()
                || !run(&mut flow, &mut io, side, &mut coder, head, part, near)
            {
                return None;
            }
            continue;
        }
        // marks are counted from the beginning of the picture
        let first = u64::from(part.row) * u64::from(head.across());
        let mark = first.checked_div(head.restart.into()).unwrap_or(0) & 7;
        if plain.read(own, mark as u8) != own.len() {
            return None;
        }
        // into the slack
        *plain.bytes.mut_ptr().add(plain.bytes.len()) = part.next;
        again.resize(bytes.len());
        let tables = |all: &[head::Codes; 4]| all.iter().map(Reading::new).collect();
        let mut side = Packing {
            source: BitReader::new(&plain.bytes, part.skip.into()),
            dc: tables(&head.dc),
            ac: tables(&head.ac),
            before: part.dc.map(i32::from),
            of: codes_of(head),
            restart: head.restart.into(),
            marks: &plain.marks,
            ones: part.ones,
            last: part.last,
            again: Making::new(head, part, again),
        };
        let good = run(&mut flow, &mut io, &mut side, &mut coder, head, part, near);
        // the last bits may lie in a byte that comes with the next part
        if !good || side.source.at / 8 != plain.bytes.len() as u64 || !side.again.is_done(part) || again[..] != *bytes {
            return None;
        }
    }
    flow.end(io).then_some(out)
}

// ---- unpacking

/// Makes the bytes of a part of its blocks.
struct Making {
    to: BitWriter,
    dc: Vec<Writing>,
    ac: Vec<Writing>,
    before: [i32; MAX_COMPONENTS],
    of: [(usize, usize); MAX_COMPONENTS],
    restart: u64,
    ones: bool,
    last: bool,
}
impl Making {
    /// `to`: exactly as large as it has to be.
    unsafe fn new(head: &Head, part: &Part, to: &mut [u8]) -> Self {
        Self {
            to: BitWriter::new(to.as_mut_ptr_range(), part.bits.into(), part.skip.into()),
            dc: head.dc.iter().map(Writing::new).collect(),
            ac: head.ac.iter().map(Writing::new).collect(),
            before: part.dc.map(i32::from),
            of: codes_of(head),
            restart: head.restart.into(),
            ones: part.ones,
            last: part.last,
        }
    }
    #[inline(always)]
    fn take(&mut self, c: usize, b: &Block) -> bool {
        let now = i32::from(b.at[0]);
        let (dc, ac) = self.of[c];
        let good = self.to.block(now - self.before[c], b, &self.dc[dc], &self.ac[ac]);
        self.before[c] = now;
        good
    }
    #[inline(always)]
    fn unit(&mut self, number: u64, is_last: bool) -> bool {
        if is_last && self.last {
            return self.to.align(self.ones, None);
        }
        if self.restart != 0 && (number + 1).is_multiple_of(self.restart) {
            self.before = [0; MAX_COMPONENTS];
            return self.to.align(self.ones, Some(((number + 1) / self.restart - 1) as u8 & 7));
        }
        true
    }
    fn is_done(&mut self, part: &Part) -> bool {
        self.to.stop() && (!part.end || self.to.bytes(&END)) && self.to.is_done()
    }
}
struct Taker<'a> {
    input: &'a [u8],
}
impl Flow for Taker<'_> {
    type Io = Taking;
    unsafe fn begin(&mut self) -> Option<Taking> {
        let (size, rest) = self.input.split_first_chunk::<3>()?;
        let size = usize::from(size[0]) | usize::from(size[1]) << 8 | usize::from(size[2]) << 16;
        let (own, rest) = rest.split_at_checked(size)?;
        self.input = rest;
        let mut source = RansReader::default();
        let r = own.as_ptr_range();
        source.init(r.start, r.end).then_some(Taking { source, count: 0 })
    }
    unsafe fn end(&mut self, io: Taking) -> bool {
        io.source.finished_cleanly()
    }
    #[inline(always)]
    fn count(io: &Taking) -> usize {
        io.count as usize
    }
}
struct Unpacking(Making);
impl Side for Unpacking {
    #[inline(always)]
    unsafe fn bring(&mut self, _: usize, _: (usize, usize), _: &mut Block) -> bool {
        true
    }
    #[inline(always)]
    unsafe fn take(&mut self, c: usize, _: (usize, usize), b: &mut Block) -> bool {
        let good = self.0.take(c, b);
        b.clear();
        good
    }
    #[inline(always)]
    unsafe fn unit(&mut self, number: u64, is_last: bool) -> bool {
        self.0.unit(number, is_last)
    }
}

struct Planned<'a> {
    /// The number of its head.
    head: usize,
    part: Part,
    scans: Option<Scans>,
    more: &'a [u8],
}
/// Makes the bytes of pieces again, one after the other.
pub struct Decoder<'a> {
    parts: Vec<Planned<'a>>,
    heads: Vec<Head>,
    flow: Taker<'a>,
    io: Taking,
    coder: Coder<'a>,
    near: &'a mut Buffer<Near>,
    planes: &'a mut Planes,
    next: usize,
}
impl<'a> Decoder<'a> {
    /// `count`: how many parts there are. None if the input is damaged.
    ///
    /// # Safety
    /// `input` can be read `SLACK` bytes past its end.
    pub unsafe fn new(input: &'a [u8], count: usize, ws: &'a mut Workspace) -> Option<Self> {
        let mut r = ByteReader::new(input);
        let mut parts = heap::list(count.min(input.len()));
        let mut heads: Vec<Head> = Vec::new();
        for _ in 0..count {
            let mut scans = None;
            if r.rest().first() == Some(&WITH_SCANS) {
                r.byte();
                heads.add(Head::read_short(&mut r)?);
                scans = Some(Scans::read(&mut r)?);
            } else {
                // what comes after one with scans never refers to that
                let known = heads.last().filter(|_| parts.last().is_none_or(|p: &Planned| p.scans.is_none()));
                let head = Head::read_after(known, &mut r)?;
                if let Some(head) = head {
                    heads.add(head);
                }
            }
            let part = Part::read(heads.last()?.components.len(), &mut r)?;
            parts.add(Planned { head: heads.len() - 1, part, scans, more: r.bytes(part.more.into()) });
        }
        let mut flow = Taker { input: r.rest() };
        let io = flow.begin()?;
        let Workspace { memory, near, planes, .. } = ws;
        Some(Self { parts, heads, flow, io, coder: Coder::new(memory), near, planes, next: 0 })
    }
    /// The bytes of the next part, exactly as many as there is room for. False when the input is damaged.
    pub fn next(&mut self, to: &mut [u8]) -> bool {
        let Some(Planned { head, part, scans, more }) = self.parts.get(self.next) else { return false };
        let head = &self.heads[*head];
        self.next += 1;
        // behind it there may be something else
        let Some(own) = to.len().checked_sub(more.len()) else { return false };
        let (to, rest) = to.split_at_mut(own);
        if rest.len() != usize::from(part.more) {
            return false;
        }
        rest.copy_from_slice(more);
        let (units, rows) = (u64::from(head.across()), head.down());
        // every block takes two bits or more, or at least one in the first of several scans
        if part.row + part.rows > rows || units * u64::from(part.rows) > 8 * to.len() as u64 {
            return false;
        }
        if let Some(scans) = scans {
            let whole = part.row == 0 && part.rows == rows && self.planes.begin(head);
            return whole
                && unsafe {
                    let side = &mut Held { planes: self.planes, bring: false };
                    run(&mut self.flow, &mut self.io, side, &mut self.coder, head, part, self.near) && {
                        let mut w = BitWriter::new(to.as_mut_ptr_range(), 0, 0);
                        scans::write_all(head, scans, self.planes, &mut w)
                            && (!part.end || w.bytes(&END))
                            && w.stop()
                            && w.is_done()
                    }
                };
        }
        if head.progressive {
            return false;
        }
        unsafe {
            let mut side = Unpacking(Making::new(head, part, to));
            run(&mut self.flow, &mut self.io, &mut side, &mut self.coder, head, part, self.near) && side.0.is_done(part)
        }
    }
    /// Whether everything has been used.
    pub fn is_done(mut self) -> bool {
        self.next == self.parts.len() && unsafe { self.flow.end(self.io) } && self.flow.input.is_empty()
    }
}

/// What is worth to be coded in here: where the scan begins in the file, and its parts with the places where they begin.
pub struct Photo {
    pub head: Head,
    pub parts: Vec<(Range<usize>, Part)>,
    pub scans: Option<Scans>,
}
/// Looks at a file that begins with a JPEG picture. Parts have about `size` bytes. None if it is not one that can be made again.
///
/// # Safety
/// `file` can be read `SLACK` bytes past its end.
pub unsafe fn find(file: &[u8], size: usize) -> Option<Photo> {
    const { assert!(SLACK >= 32) };
    let mut head = Head::default();
    let (scan, begin) = head.read(file, 0)?;
    let alone = head.components.len() == 1;
    if head.progressive || scan.components.len() != head.components.len() {
        let mut ws = Workspace::default();
        let Workspace { plain, planes, again, .. } = &mut ws;
        let (scans, bytes) = scans::read_all(&head, scan, file, begin, planes, plain, again)?;
        let end = file[bytes.end..].starts_with(&END);
        let part = Part { rows: head.down(), last: true, end, ..Default::default() };
        let bytes = bytes.start..bytes.end + if end { END.len() } else { 0 };
        return Some(Photo { head, parts: vec![(bytes, part)], scans: Some(scans) });
    }
    if head.components.iter().any(|c| head.dc[usize::from(c.dc)].is_empty() || head.ac[usize::from(c.ac)].is_empty()) {
        return None;
    }
    let (units, rows) = (head.across(), head.down());
    let mut plain = Plain::default();
    let end = begin + plain.read(&file[begin..], 0);
    let is_ended = file[end..].starts_with(&END);
    // where rows of units begin, with what is known there
    let mut starts: Vec<(u64, [i32; MAX_COMPONENTS])> = heap::list(rows as usize + 1);
    let interval = u64::from(head.restart);
    let ones;
    // Small ones share a block, which cannot be coded if anything in one of them is strange. So these are read as a whole.
    const LARGE: usize = 64 << 10;
    if interval != 0 && interval.is_multiple_of(units.into()) && plain.bytes.len() > LARGE {
        // every so many rows there is a mark, and nothing has to be read for that
        let each = (interval / u64::from(units)) as u32;
        if plain.marks.len() as u32 != (rows - 1) / each {
            return None;
        }
        let bits = |byte: u32| 8 * u64::from(byte);
        starts.push((0, [0; MAX_COMPONENTS]));
        for row in 1..rows {
            starts.push(if row % each == 0 {
                (bits(plain.marks[(row / each) as usize - 1]), [0; MAX_COMPONENTS])
            } else {
                (u64::MAX, [0; MAX_COMPONENTS]) // unknown
            });
        }
        starts.push((bits(plain.bytes.len() as u32), [0; MAX_COMPONENTS]));
        // the padding shows at the first mark with any
        let last = |at: u32| plain.bytes.get((at as usize).wrapping_sub(1)).copied();
        let ends = plain.marks.iter().copied().chain([plain.bytes.len() as u32]).filter_map(last);
        let odd = ends.filter(|b| b & 1 != 0).count();
        ones = 2 * odd >= plain.marks.len();
    } else {
        let tables = |all: &[head::Codes; 4]| all.iter().map(Reading::new).collect::<Vec<_>>();
        let (dc, ac) = (tables(&head.dc), tables(&head.ac));
        let mut r = BitReader::new(&plain.bytes, 0);
        let mut before = [0; MAX_COMPONENTS];
        let mut b = Block::EMPTY;
        let mut marks = plain.marks.iter();
        let mut pad = 2;
        let mut number = 0u64;
        for _ in 0..rows {
            starts.push((r.at, before));
            for _ in 0..units {
                for (c, x) in head.components.iter().enumerate() {
                    let blocks = if alone { 1 } else { x.wide * x.high };
                    for _ in 0..blocks {
                        before[c] += r.block(&dc[usize::from(x.dc)], &ac[usize::from(x.ac)], &mut b)?;
                        if before[c].abs() > MOST_DC {
                            return None;
                        }
                    }
                }
                number += 1;
                let is_last = number == u64::from(units) * u64::from(rows);
                if is_last || (interval != 0 && number.is_multiple_of(interval)) {
                    let x = r.align()?;
                    if x != 2 {
                        if pad != 2 && pad != x {
                            return None;
                        }
                        pad = x;
                    }
                    if !is_last {
                        before = [0; MAX_COMPONENTS];
                        if r.at != 8 * u64::from(*marks.next()?) {
                            return None;
                        }
                    }
                }
            }
            if !r.is_inside() {
                return None;
            }
        }
        starts.push((r.at, before));
        if r.at != 8 * plain.bytes.len() as u64 {
            return None;
        }
        ones = pad != 0;
    }

    let mut photo = Photo { head, parts: Vec::new(), scans: None };
    let mut first = 0;
    let place = |at: u64| begin + plain.place((at / 8) as usize);
    for row in 1..=rows {
        let (at, _) = starts[row as usize];
        if at == u64::MAX
            || (row != rows
                && ((at - starts[first].0) / 8 < size as u64 || (starts[rows as usize].0 - at) / 8 < size as u64 / 2))
        {
            continue;
        }
        let (from, dc) = starts[first];
        let skip = (from % 8) as u8;
        let part = Part {
            row: first as u32,
            rows: row - first as u32,
            skip,
            bits: if skip != 0 { plain.bytes[(from / 8) as usize] >> (8 - skip) } else { 0 },
            dc: dc.map(|x| x as i16),
            last: row == rows,
            ones,
            end: row == rows && is_ended,
            more: 0,
            next: if at % 8 != 0 { plain.bytes[(at / 8) as usize] } else { 0 },
        };
        let until = if row == rows { end + if is_ended { END.len() } else { 0 } } else { place(at) };
        photo.parts.push((place(from)..until, part));
        first = row as usize;
    }
    Some(photo)
}
