//! How a group is restored.
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use super::group::{IN_PARTS, Job, METADATA_PART, most_in_parts};
use super::index::*;
use crate::base::agenda::{Agenda, Team};
use crate::base::aside::Aside;
use crate::base::bytes::ByteReader;
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Lease, Stock};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Priority, attempt, lock};
use crate::base::system::raise_priority;
use crate::base::topology::cache_groups;
use crate::base::{Buffer, Fault, Handed, Res, SLACK, trace};
use crate::card::{self, Help, Helper, LIMITS};
use crate::codec::text::lzp::histogram;
use crate::codec::text::words::Dictionary;
use crate::codec::text::{lzp, wide};
use crate::codec::{bwt, exe, jpeg, lz, quick, replay, runs, samples};

/// A part of a group that somebody wants.
#[derive(Clone, Copy, Debug)]
pub struct Stretch {
    pub offset: u64,
    pub size: u64,
}

/// Where a group comes from and where it goes.
#[derive(Clone, Copy)]
pub struct Ends<'a> {
    /// Memory for the whole group plus `SLACK`. Called by worker threads, for the first time when a good part of the work is
    /// done, and always has the same result.
    pub raw: &'a (dyn Fn() -> Res<*mut u8> + Sync),
    /// Reads the bytes of a block, with `SLACK` readable bytes past their end.
    pub payload: &'a (dyn Fn(usize) -> Res<Buffer<u8>> + Sync),
    /// Told by worker threads as stretches (offset, size) are completed.
    pub ready: &'a (dyn Fn(u64, u64) -> Res + Sync),
    /// Brings what lies in earlier groups, by its position among all that groups have.
    pub earlier: &'a (dyn Fn(u64, &mut [u8]) -> Res + Sync),
}

/// Copies that it takes to restore the parts of a group that somebody wants.
struct Copies<'a> {
    /// What has been opened and is to be made again.
    remakes: Vec<&'a Remake>,
    /// Within the group, sorted by target.
    near: Vec<Repeat>,
    /// From earlier groups, only the parts that are wanted.
    far: Vec<Repeat>,
}
impl<'a> Copies<'a> {
    /// Adds the sources of the near ones to `wanted`, or wants everything if there is none.
    fn of(group: &'a Group, mut wanted: Option<&mut Ranges>) -> Self {
        // First of all, because contents can be copies of something. Nobody copies what is made again.
        let is_wanted = |x: &&Remake| wanted.as_ref().is_none_or(|w| w.has_some_of(x));
        let remakes: Vec<&Remake> = heap::gather(group.remakes.iter().filter(is_wanted));
        if let Some(wanted) = &mut wanted {
            for x in &remakes {
                wanted.add(x.from - x.window, x.window + x.content);
                wanted.add(x.notes, x.notes_size);
            }
        }
        // Near copies may build on each other, but always on something earlier: going backwards finds all of them. Nothing they
        // need comes from far away.
        let (mut near, mut far) = (Vec::new(), Vec::new());
        for c in group.repeats.iter().rev().filter(|c| !c.is_hole()) {
            match &mut wanted {
                _ if c.is_far() => {}
                None => near.add(*c),
                Some(wanted) if wanted.touches(c.to, c.size) => {
                    near.add(*c);
                    wanted.add(c.from as u64, c.size);
                }
                _ => {}
            }
        }
        near.reverse();
        for c in group.far_copies() {
            match &wanted {
                None => far.add(*c),
                Some(wanted) => wanted.each(c.to, c.size, |to, size| {
                    far.add(Repeat { to, from: c.from + (to - c.to) as i64, size });
                }),
            }
        }
        Self { remakes, near, far }
    }
}
/// Calls f(position among all that groups have, size) for everything that `decode_group` is going to need of earlier groups.
pub fn needed_from_earlier(group: &Group, wanted: &[Stretch], mut f: impl FnMut(u64, u64)) {
    if group.far_copies().next().is_none() {
        return;
    }
    let mut ranges = Ranges::of(wanted);
    let copies = Copies::of(group, if wanted.is_empty() { None } else { Some(&mut ranges) });
    copies.far.iter().for_each(|c| f(group.source_of(c), c.size));
}

/// What it takes to restore some parts of a group: everything in the group itself, and the parts of far copies among it.
pub fn needed(group: &Group, wanted: Ranges) -> (Ranges, Vec<Repeat>) {
    let mut all = wanted;
    let far = Copies::of(group, Some(&mut all)).far;
    (all, far)
}

/// Restores the parts of the group that lie in `wanted` (sorted, disjoint stretches; empty = everything). `chained`: whether
/// LZ blocks probably need earlier ones, a guess that only decides on the order of work. `help`: from the graphics card.
pub fn decode_group(
    group: &Group, wanted: &[Stretch], ends: Ends, job: Job, chained: bool, help: Option<&Help>,
) -> Res {
    let _span = trace::span("(decode)");
    let mut d = Decoder {
        group,
        ends,
        job,
        live: LiveMap::new(&group.repeats, group.whole()),
        wanted: Ranges::of(wanted),
        everything: wanted.is_empty(),
        words: OnceLock::new(),
        samples_space: Stock::new(),
        photos_space: Stock::new(),
        sort_space: Stock::new(),
        help,
    };
    let copies = Copies::of(group, if d.everything { None } else { Some(&mut d.wanted) });
    d.restore_blocks(chained)?;
    d.make_far_copies(&copies.far)?;
    d.fill_holes(&copies.near)?;
    d.make_copies(&copies.near)?;
    d.make_again(copies.remakes)
}

/// Disjoint stretches of the group. There can be as many as there are copies, each of which adds one.
#[derive(Clone, Default)]
pub struct Ranges(BTreeMap<u64, u64>); // beginnings and ends
impl Ranges {
    fn of(all: &[Stretch]) -> Self {
        let mut ranges = Self::default();
        all.iter().for_each(|s| ranges.add(s.offset, s.size));
        ranges
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn iter(&self) -> impl Iterator<Item = Stretch> {
        self.0.iter().map(|(&begin, &end)| Stretch { offset: begin, size: end - begin })
    }
    pub fn add(&mut self, mut offset: u64, size: u64) {
        if size == 0 {
            return;
        }
        let mut end = offset + size;
        // all that begin before the end and end behind the beginning, from the last one on
        while let Some((&a, &b)) = self.0.range(..=end).next_back() {
            if b < offset {
                break;
            }
            offset = offset.min(a);
            end = end.max(b);
            self.0.remove(&a);
        }
        self.0.insert(offset, end);
    }
    pub fn touches(&self, offset: u64, size: u64) -> bool {
        // the last one that begins before the end
        size != 0 && self.0.range(..offset + size).next_back().is_some_and(|(_, &end)| end > offset)
    }
    /// Whether it has bytes that are made again there. What lies between slices is not: that is the file's own.
    pub fn has_some_of(&self, x: &Remake) -> bool {
        self.touches(x.to, x.end() - x.to) && x.places().any(|(at, size)| self.touches(at, size))
    }
    /// Calls f(offset, size) for everything in [offset, offset + size) that belongs to a stretch.
    pub fn each(&self, offset: u64, size: u64, mut f: impl FnMut(u64, u64)) {
        let first = self.0.range(..=offset).next_back().map_or(offset, |(&a, _)| a);
        for (&a, &b) in self.0.range(first..offset + size) {
            let (a, b) = (a.max(offset), b.min(offset + size));
            if a < b {
                f(a, b - a);
            }
        }
    }
}

/// What a thread needs for the different kinds of blocks.
#[derive(Default)]
struct Space {
    lz: lz::Workspace,
    copies: Vec<lz::Sequence>,
    quick: quick::Workspace,
    runs: runs::Workspace,
    repeats: lzp::Workspace,
    filter: exe::Decoder,
    tokens: Buffer<u8>,
    plain: Buffer<u8>,
    room: Room,
}
/// For a piece: text without its words, code, and the piece itself when it does not lie in the group in one piece.
#[derive(Default)]
struct Room {
    narrow: Buffer<u8>,
    code: Buffer<u8>,
    aside: Buffer<u8>,
}
thread_local!(static SPACE: PerThread<Space> = const { PerThread::new() });

struct Decoder<'a> {
    group: &'a Group,
    ends: Ends<'a>,
    job: Job<'a>,
    live: LiveMap,
    wanted: Ranges,
    everything: bool,
    words: OnceLock<Res<Dictionary>>,
    samples_space: Stock<samples::Workspace>,
    photos_space: Stock<jpeg::Workspace>,
    sort_space: Stock<bwt::Workspace>,
    help: Option<&'a Help>,
}
fn good(b: bool) -> Res {
    if b { Ok(()) } else { Err(Fault::Damaged) }
}
impl Decoder<'_> {
    /// Whether so many threads work at the same time that the caches they share are too small for all.
    fn crowded(&self) -> bool {
        self.job.pool.size() > 4
    }
    fn needed(&self, p: &Piece) -> bool {
        let mut any = self.everything;
        if !any {
            self.live.each(p.offset, p.size.into(), |at, n| any = any || self.wanted.touches(at, n));
        }
        any
    }
    fn needs(&self, b: &Block) -> bool {
        b.pieces.iter().any(|p| self.needed(p))
    }
    /// The payload of a block, readable `SLACK` bytes past its end.
    fn checked(&self, block: usize) -> Res<Buffer<u8>> {
        self.job.check()?;
        let p = (self.ends.payload)(block)?;
        good(hash_leaf(&p, 0) as u32 == self.group.blocks[block].check)?;
        Ok(p)
    }
    /// The words of the group, read when somebody needs them. Empty if there is no dictionary.
    fn dictionary(&self) -> Res<&Dictionary> {
        // The operating system's exception for a failing disk would pass by without unwinding, and all others who need the
        // words would wait for ever: `attempt` turns it into a fault in here.
        let words = self.words.get_or_init(|| {
            attempt(|| {
                let Some(block) = self.group.blocks.iter().position(|b| b.codec == Codec::Dictionary) else {
                    return Ok(Dictionary::default());
                };
                let _span = trace::span("dictionary");
                let packed = self.checked(block)?;
                let plain = unpack_small(&packed).ok_or(Fault::Damaged)?;
                Dictionary::parse(&plain).ok_or(Fault::Damaged)
            })
        });
        words.as_ref().map_err(Clone::clone)
    }
    /// Lets write(to) produce the bytes of a piece, in place where possible, and reports them. `write` stays inside its slice.
    fn restore(&self, p: &Piece, aside: &mut Buffer<u8>, write: impl FnOnce(&mut [u8]) -> Res) -> Res {
        let raw = (self.ends.raw)()?;
        let size = p.size as usize;
        // every byte of the group belongs to one piece
        let there = |at: u64, n: u64| unsafe { core::slice::from_raw_parts_mut(raw.add(at as usize), n as usize) };
        if let Some(at) = self.live.in_one_piece(p.offset, p.size.into()) {
            write(there(at, p.size.into()))?;
        } else {
            aside.resize(size);
            write(aside)?;
            let mut from = &aside[..];
            self.live.each(p.offset, p.size.into(), |at, n| {
                there(at, n).copy_from_slice(from.split_off(..n as usize).unwrap());
            });
        }
        self.job.done(p.size.into());
        let mut r = Ok(());
        self.live.each(p.offset, p.size.into(), |at, n| {
            if r.is_ok() {
                r = (self.ends.ready)(at, n);
            }
        });
        r
    }

    // ---- sorted blocks

    fn restore_sorted(&self, p: &Piece, data: &[u8]) -> Res {
        PerThread::with(&SPACE, |space| {
            let _span = trace::span("restore text");
            let mut data = data;
            if p.transform & REPEATS != 0 {
                let text = if p.transform & NARROW != 0 { p.narrow } else { p.size } as usize;
                let room = if p.transform & WORDS != 0 { Dictionary::bound(text) } else { text };
                let tokens = &mut space.tokens;
                tokens.resize(room + SLACK);
                let (from, to) = (data.as_ptr(), tokens.mut_ptr());
                let n = unsafe { lzp::decode(from, data.len(), to, room, &mut space.repeats) };
                data = &tokens[..n.ok_or(Fault::Damaged)?];
            }
            let Room { aside, narrow, .. } = &mut space.room;
            self.restore(p, aside, |to| {
                if p.transform & REVERSED == 0 {
                    return self.restore_text(p, data, to, narrow);
                }
                good(data.len() == to.len())?;
                for (to, from) in to.iter_mut().zip(data.iter().rev()) {
                    *to = *from;
                }
                Ok(())
            })
        })
    }
    /// The last steps for a piece of text: from words without repeats to what it was.
    fn restore_text(&self, p: &Piece, data: &[u8], to: &mut [u8], narrow: &mut Buffer<u8>) -> Res {
        let put_words = |data: &[u8], to: &mut [u8]| {
            let words = self.dictionary()?;
            good(!words.is_empty() && unsafe { words.decode(data, to.as_mut_ptr(), to.len()) })
        };
        if p.transform & NARROW == 0 {
            if p.transform & WORDS != 0 {
                return put_words(data, to);
            }
            good(data.len() == to.len())?;
            to.copy_from_slice(data);
            return Ok(());
        }
        let mut data = data;
        if p.transform & WORDS != 0 {
            narrow.resize(p.narrow as usize);
            put_words(data, narrow)?;
            data = narrow;
        }
        good(data.len() == p.narrow as usize && wide::widen(data, to))
    }

    fn open_sorted(&self, index: usize) -> Res<SortedBlock<'_>> {
        let block = &self.group.blocks[index];
        let payload = self.checked(index)?;
        let mut r = ByteReader::new(&payload);
        let total = r.left();
        let n = r.number_up_to(bwt::MAX_BLOCK as u64) as usize;
        let lanes = r.number_up_to(bwt::MAX_LANES as u64) as usize;
        good(r.ok() && n != 0 && n as u64 == block.content() && lanes != 0)?;
        let starts: Vec<u32> = r.bytes(4 * lanes as u64).as_chunks().0.iter().map(|x| u32::from_le_bytes(*x)).collect();
        let parts = r.number_up_to(1024.min(n as u64)) as usize;
        good(r.ok() && parts != 0)?;
        let border = |part: usize| n * part / parts;
        let mut coded = heap::list(parts);
        for k in 0..parts {
            let symbols = border(k)..border(k + 1);
            let size = r.number_up_to(total as u64) as usize;
            let plain = size == 0;
            coded.push(Coded { size: if plain { symbols.len() } else { size }, at: 0, plain, symbols });
        }
        for part in &mut coded {
            part.at = total - r.left();
            r.bytes(part.size as u64);
        }
        good(r.ok() && r.at_end())?;
        let mut sorted = Buffer::with_size(n);
        sorted.clear_slack();
        let for_card = self.help.is_some() && is_for_card(n as u64) && bwt::plausible(n, &starts);
        Ok(SortedBlock {
            block,
            payload: Handed::new(payload),
            n,
            starts,
            coded,
            sorted: Handed::new(sorted),
            text: Handed::default(),
            parts_left: AtomicUsize::new(parts),
            pieces_left: AtomicUsize::new(block.pieces.len()),
            for_card,
            check: (core::array::from_fn(|_| AtomicU32::new(0)), AtomicUsize::new(0)),
        })
    }

    // ---- pictures and sound

    fn restore_samples(&self, index: usize) -> Res {
        let data = self.checked(index)?;
        let mut r = ByteReader::new(&data);
        let vintage = self.group.vintage;
        let kind = r.byte();
        let mut s = samples::Shape::default();
        if vintage == Vintage::First {
            (s.width, s.big, s.negative, s.channels) = (1 + (kind & 1), kind & 2 != 0, kind & 4 != 0, 1 + (kind >> 3));
        } else {
            (s.width, s.big, s.negative) = (1 + (kind & 3), kind & 4 != 0, kind & 8 != 0);
            s.channels = 1 + (kind >> 4);
            if s.width > 2 {
                let more = r.byte();
                (s.float, s.rest, s.scale) = (more & 1 != 0, more & 2 != 0, r.byte() as i8);
                if more & 4 != 0 {
                    s.gain = r.bytes(8).try_into().map_or(0, u64::from_le_bytes);
                }
            }
        }
        s.row = r.number_up_to(samples::MAX_ROW.into()) as u32;
        s.skip = r.number_up_to(63) as u32;
        good(r.ok() && s.valid())?;
        let body = r.rest();
        let _span = trace::span("samples");
        let mut space = self.samples_space.take();
        PerThread::with(&SPACE, |own| {
            self.restore(&self.group.blocks[index].pieces[0], &mut own.room.aside, |to| {
                let (from, n) = (body.as_ptr(), body.len());
                good(unsafe { samples::decode(from, n, to.as_mut_ptr(), to.len(), &s, vintage, &mut space) })
            })
        })
    }

    /// One part after the other, because the models learn from all of them. What nobody wants goes aside.
    fn restore_photos(&self, index: usize) -> Res {
        let data = self.checked(index)?;
        let pieces = &self.group.blocks[index].pieces;
        let _span = trace::span("photos");
        let mut space = self.photos_space.take();
        PerThread::with(&SPACE, |own| {
            let aside = &mut own.room.aside;
            // the payload stays until all is done
            let made = unsafe { jpeg::Decoder::new(&data, pieces.len(), &mut space) };
            let mut photos = made.ok_or(Fault::Damaged)?;
            let last = pieces.iter().rposition(|p| self.needed(p)).map_or(0, |i| i + 1);
            for p in &pieces[..last] {
                self.job.check()?;
                if self.needed(p) {
                    self.restore(p, aside, |to| good(photos.next(to)))?;
                } else {
                    aside.resize(p.size as usize);
                    good(photos.next(aside))?;
                }
            }
            good(last != pieces.len() || photos.is_done())
        })
    }

    fn restore_stored(&self, index: usize) -> Res {
        let data = self.checked(index)?;
        let mut rest = &data[..];
        PerThread::with(&SPACE, |space| {
            for p in &self.group.blocks[index].pieces {
                let from = rest.split_off(..p.size as usize).ok_or(Fault::Damaged)?;
                if self.needed(p) {
                    self.restore(p, &mut space.room.aside, |to| {
                        to.copy_from_slice(from);
                        Ok(())
                    })?;
                }
            }
            Ok(())
        })
    }

    /// Everything in such a block is there at once, and nothing else has to wait for it.
    fn restore_quick(&self, index: usize) -> Res {
        let data = self.checked(index)?;
        let b = &self.group.blocks[index];
        let content = b.content() as usize;
        let mut r = ByteReader::new(&data);
        let size = r.number_up_to(data.len() as u64) as usize;
        let body = r.bytes(if size != 0 { size } else { content } as u64);
        let sides: Vec<&[u8]> =
            heap::gather(b.pieces.iter().map(|p| if p.transform & CODE != 0 { r.sized() } else { &[][..] }));
        good(r.ok() && r.at_end())?;
        PerThread::with(&SPACE, |space| {
            let Space { quick: own, plain, room, filter, .. } = space;
            let mut decode = |to: *mut u8| {
                let _span = trace::span("quick");
                good(unsafe { quick::decode(body.as_ptr(), size, to, content, own) })
            };
            if size != 0 && b.pieces.len() == 1 && b.pieces[0].transform == 0 {
                return self.restore(&b.pieces[0], &mut room.aside, |to| decode(to.as_mut_ptr()));
            }
            let mut from = body;
            if size != 0 {
                plain.resize(content);
                decode(plain.mut_ptr())?;
                plain.clear_slack();
                from = plain;
            }
            for (p, side) in b.pieces.iter().zip(sides) {
                let main = from.split_off(..p.coded as usize).ok_or(Fault::Damaged)?;
                if self.needed(p) {
                    self.restore_matched(p, main, side, room, filter)?;
                }
            }
            Ok(())
        })
    }

    fn restore_matched(&self, p: &Piece, main: &[u8], side: &[u8], room: &mut Room, filter: &mut exe::Decoder) -> Res {
        let _span = trace::span("restore code");
        let Room { aside, code, narrow } = room;
        self.restore(p, aside, |to| {
            if p.transform & CODE == 0 {
                return self.restore_text(p, main, to, narrow);
            }
            // it may write a little past the end, which can belong to a neighbour
            code.resize(to.len());
            good(unsafe { filter.decode(main, side, code.mut_ptr(), to.len()) })?;
            to.copy_from_slice(code);
            Ok(())
        })
    }
    fn restore_here(&self, p: &Piece, main: &[u8], side: &[u8]) -> Res {
        PerThread::with(&SPACE, |space| self.restore_matched(p, main, side, &mut space.room, &mut space.filter))
    }
    fn restore_alone(&self, index: usize) -> Res {
        match self.group.blocks[index].codec {
            Codec::Samples => self.restore_samples(index),
            Codec::Quick => self.restore_quick(index),
            Codec::Photos => self.restore_photos(index),
            _ => self.restore_stored(index),
        }
    }

    // ---- copies

    /// Whole ones from other groups, which wait for nothing in this one.
    fn make_far_copies(&self, copies: &[Repeat]) -> Res {
        // tasks of about the same number of bytes: long ones are cut, small ones done together
        const TASK: u64 = 256 << 10;
        let mut parts: Vec<Repeat> = Vec::new();
        let (mut borders, mut bytes) = (vec![0], 0);
        for c in copies {
            for skip in (0..c.size).step_by(TASK as usize) {
                let size = TASK.min(c.size - skip);
                parts.add(Repeat { to: c.to + skip, from: c.from + skip as i64, size });
                bytes += size;
                if bytes >= TASK {
                    borders.add(parts.len());
                    bytes = 0;
                }
            }
        }
        if bytes != 0 {
            borders.add(parts.len());
        }
        self.job.pool.each(borders.len() - 1, Priority::Normal, |t| {
            self.job.check()?;
            let _span = trace::span("far copies");
            let raw = (self.ends.raw)()?;
            for c in &parts[borders[t]..borders[t + 1]] {
                // targets do not overlap
                let to = unsafe { core::slice::from_raw_parts_mut(raw.add(c.to as usize), c.size as usize) };
                (self.ends.earlier)(self.group.source_of(c), to)?;
                self.job.done(c.size);
                (self.ends.ready)(c.to, c.size)?;
            }
            Ok(())
        })
    }
    /// Copies whose sources hold results of other copies have to wait for those. `copies` are sorted by target.
    fn make_copies(&self, copies: &[Repeat]) -> Res {
        let mut rounds: Vec<Vec<usize>> = Vec::new();
        let mut round = heap::filled(0, copies.len());
        for (i, c) in copies.iter().enumerate() {
            let made = &copies[..i];
            let from = c.from as u64;
            let first = made.partition_point(|x| x.end() <= from);
            let of = |k: usize| round[k] + 1;
            let last = made[first..].iter().take_while(|x| x.to < from + c.size).count() + first;
            round[i] = (first..last).map(of).max().unwrap_or(0);
            if rounds.len() <= round[i] {
                rounds.stretch(round[i] + 1, Vec::new());
            }
            rounds[round[i]].add(i);
        }
        for list in rounds {
            // tasks of about the same number of bytes, small ones, because finishing a stretch of a file means more work
            const TASK: u64 = 32 << 10;
            let (mut borders, mut bytes) = (vec![0], 0);
            for (k, &i) in list.iter().enumerate() {
                bytes += copies[i].size;
                if bytes >= TASK || k + 1 == list.len() {
                    borders.add(k + 1);
                    bytes = 0;
                }
            }
            self.job.pool.each(borders.len() - 1, Priority::Normal, |t| {
                self.job.check()?;
                let _span = trace::span("copies");
                let raw = (self.ends.raw)()?;
                for &i in &list[borders[t]..borders[t + 1]] {
                    let c = &copies[i];
                    // every source ends before its target begins
                    let (from, to) = unsafe { (raw.add(c.from as usize), raw.add(c.to as usize)) };
                    unsafe { core::ptr::copy_nonoverlapping(from, to, c.size as usize) };
                    self.job.done(c.size);
                    (self.ends.ready)(c.to, c.size)?;
                }
                Ok(())
            })?;
        }
        Ok(())
    }
    /// Holes were zeros when the repeats were found, so a copy can begin or end in one. Nobody else looks at them.
    fn fill_holes(&self, copies: &[Repeat]) -> Res {
        if !self.group.repeats.iter().any(Repeat::is_hole) {
            return Ok(());
        }
        let mut sources = Ranges::default();
        for c in copies {
            sources.add(c.from as u64, c.size);
        }
        let mut raw = None;
        for c in self.group.repeats.iter().filter(|c| c.is_hole()) {
            let mut r = Ok(());
            sources.each(c.to, c.size, |at, n| {
                let raw = match raw {
                    Some(raw) => raw,
                    None => match (self.ends.raw)() {
                        Ok(there) => *raw.insert(there),
                        Err(e) => return r = Err(e),
                    },
                };
                unsafe { core::ptr::write_bytes(raw.add(at as usize), 0, n as usize) };
            });
            r?;
        }
        Ok(())
    }

    /// Makes the bytes again that files had packed, from their content.
    fn make_again(&self, mut remakes: Vec<&Remake>) -> Res {
        remakes.sort_by_key(|x| core::cmp::Reverse(x.content));
        self.job.pool.each(remakes.len(), Priority::Normal, |i| {
            self.job.check()?;
            let _span = trace::span("make again");
            let (x, raw) = (remakes[i], (self.ends.raw)()?);
            // all of that has been restored, and nobody else writes where this goes
            let there = |at: u64, n: u64| unsafe { core::slice::from_raw_parts(raw.add(at as usize), n as usize) };
            let to = |at: u64, n: u64| unsafe { core::slice::from_raw_parts_mut(raw.add(at as usize), n as usize) };
            let (notes, bytes) = (there(x.notes, x.notes_size), there(x.from - x.window, x.window + x.content));
            if x.slices.is_empty() {
                good(replay::play(notes, bytes, x.window as usize, to(x.to, x.size)))?;
            } else {
                PerThread::with(&SPACE, |space| -> Res {
                    let whole = &mut space.room.aside;
                    whole.resize(x.size as usize);
                    good(replay::play(notes, bytes, x.window as usize, whole))?;
                    let mut rest = &whole[..];
                    x.places().for_each(|(at, n)| to(at, n).copy_from_slice(rest.split_off(..n as usize).unwrap()));
                    Ok(())
                })?;
            }
            self.job.done(x.size);
            x.places().try_for_each(|(at, n)| (self.ends.ready)(at, n))
        })
    }

    // ---- everything together

    fn restore_blocks(&self, chained: bool) -> Res {
        let blocks = &self.group.blocks;
        // Large blocks have several parts, which are tasks of their own. Any others are read by the thread that decodes them,
        // so that few are in memory at a time.
        let is_large = |b: &Block| b.content() > 3 << 20;
        let sorted = (0..blocks.len()).filter(|&i| blocks[i].codec == Codec::Sorted && self.needs(&blocks[i]));
        let sorted: Vec<(usize, OnceLock<SortedBlock>)> = heap::gather(sorted.map(|i| (i, OnceLock::new())));
        self.job.pool.each(sorted.len(), Priority::Urgent, |i| {
            let (index, slot) = &sorted[i];
            if is_large(&blocks[*index]) {
                let _ = slot.set(self.open_sorted(*index)?);
            }
            Ok(())
        })?;
        let code = LzLane::new(self, Lane::Code)?;
        let text = LzLane::new(self, Lane::Text)?;

        // The longest tasks come first. How long they take depends mostly on the size they are coded in, and when a sorted
        // block has been read, half of the work on it is still to be done. LZ blocks may need the ones before them. If that
        // is likely, they come before all others and in their order: what follows them has to be done one by one, and so it
        // can go on while the rest of the list is worked on.
        #[derive(Clone, Copy)]
        enum Task {
            Words,
            Sorted(usize),
            Part(usize, usize),
            Code(usize),
            Text(usize),
            Other(usize),
        }
        let mut tasks: Vec<(u64, Task)> = Vec::new();
        // With more large blocks than the caches take at a time, one comes after the other. If all of them were ready to be unsorted at
        // the same moment, most threads would have nothing to do from then on.
        let in_order = sorted.iter().filter(|(_, slot)| slot.get().is_some()).count() > 2 * cache_groups().len();
        if blocks.iter().flat_map(|b| &b.pieces).any(|p| p.transform & WORDS != 0 && self.needed(p)) {
            tasks.add((u64::MAX, Task::Words)); // others will wait for it
        }
        for (i, (index, slot)) in sorted.iter().enumerate() {
            match slot.get() {
                None => tasks.add((u64::from(blocks[*index].size) * 2, Task::Sorted(i))),
                Some(x) => {
                    let cost = |c: &Coded| if in_order { u64::MAX / 2 - i as u64 } else { c.size as u64 * 2 };
                    tasks.add_each(x.coded.iter().enumerate().map(|(k, c)| (cost(c), Task::Part(i, k))))
                }
            }
        }
        let cost_of = |b: &Block| {
            let size = u64::from(b.size);
            let coded = match b.codec {
                Codec::Stored => size / 32,
                Codec::Photos => size * 10,
                _ => size,
            };
            coded + b.content() / 64
        };
        for k in 0..code.order.len() {
            tasks.add((if chained { u64::MAX } else { cost_of(code.block(k)) }, Task::Code(k)));
        }
        tasks.add_each((0..text.order.len()).map(|k| (u64::MAX, Task::Text(k)))); // only made in chains
        let (mut samples_blocks, mut photos_blocks) = (0, 0);
        for (i, b) in blocks.iter().enumerate() {
            if matches!(b.codec, Codec::Stored | Codec::Samples | Codec::Quick | Codec::Photos) && self.needs(b) {
                samples_blocks += usize::from(b.codec == Codec::Samples);
                photos_blocks += usize::from(b.codec == Codec::Photos);
                tasks.add((cost_of(b), Task::Other(i)));
            }
        }
        tasks.sort_by_key(|t| core::cmp::Reverse(t.0));
        self.samples_space.expect(samples_blocks);
        self.photos_space.expect(photos_blocks);
        self.sort_space.expect(sorted.len());

        let away = Away::default();
        let agenda = Agenda::new(self.job.pool);
        let threads = 1 + self.group.whole() as usize / (16 << 10);
        std::thread::scope(|scope| {
            let helped = self.help.filter(|_| card::is_allowed());
            let helped = helped.filter(|_| sorted.iter().any(|(i, _)| is_for_card(blocks[*i].content())));
            // without memory for a thread there is no help
            let waiting = helped.and_then(|help| Aside::new(scope, || self.wait_for_card(help, &agenda, &away)).ok());
            away.open.store(waiting.is_some(), Ordering::Release);
            let done = agenda.run(tasks.len(), threads, |i| match tasks[i].1 {
                Task::Words => self.dictionary().map(|_| ()),
                Task::Sorted(i) => {
                    let (index, slot) = &sorted[i];
                    let opened = self.open_sorted(*index)?;
                    let x = slot.get_or_init(|| opened);
                    (0..x.coded.len()).try_for_each(|part| self.decode_part(x, part, &agenda, &away))
                }
                Task::Part(i, part) => self.decode_part(sorted[i].1.get().unwrap(), part, &agenda, &away),
                Task::Code(k) => code.decode(k, &agenda),
                Task::Text(k) => text.decode(k, &agenda),
                Task::Other(i) => self.restore_alone(i),
            });
            lock(&away.list).1 = true;
            away.wake.notify_all();
            done.and(waiting.map_or(Ok(()), Aside::get))
        })
    }
    /// From the archive back to the sorted text. The last part is followed by the unsorting.
    fn decode_part<'t>(&'t self, x: &'t SortedBlock<'t>, part: usize, agenda: &Agenda<'t>, away: &'t Away<'t>) -> Res {
        self.job.check()?;
        {
            let _span = trace::span("runs");
            let c = &x.coded[part];
            // the payload stays until all parts are done, and every part has its own symbols
            let (from, to) = unsafe {
                (&x.payload.see()[c.at..c.at + c.size], x.sorted.see().ptr().cast_mut().add(c.symbols.start))
            };
            let n = c.symbols.len();
            if c.plain {
                unsafe { core::ptr::copy_nonoverlapping(from.as_ptr(), to, n) };
            } else {
                PerThread::with(&SPACE, |space| {
                    good(unsafe { runs::decode(from.as_ptr(), from.len(), to, n, &mut space.runs) })
                })?;
            }
        }
        if x.parts_left.fetch_sub(1, Ordering::AcqRel) == 1 {
            unsafe { x.payload.get() }.release();
            if !self.send_to_card(x, agenda, away) {
                self.unsort_here(x, agenda, away);
            }
        }
        Ok(())
    }
    fn unsort_here<'t>(&'t self, x: &'t SortedBlock<'t>, agenda: &Agenda<'t>, away: &'t Away<'t>) {
        agenda.add_team(Arc::new(Unsorting { d: self, x, away, job: Handed::new(None) }));
    }

    // ---- with the help of the graphics card

    /// False if the card is not there, not yet, or has enough to do.
    fn send_to_card<'t>(&'t self, x: &'t SortedBlock<'t>, agenda: &Agenda<'t>, away: &Away<'t>) -> bool {
        if !card::is_allowed() || !x.for_card || !away.open.load(Ordering::Acquire) {
            return false;
        }
        let Some(help) = self.help else { return false };
        let Some((card, place)) = help.card().and_then(|card| Some((card, card.take()?))) else { return false };
        let _span = trace::span("to card");
        // it stays, in case that the processor has to do it after all
        if !card.begin(place, unsafe { x.sorted.see() }, &x.starts) {
            help.failed();
            return false;
        }
        let mut list = lock(&away.list);
        heap::enqueue(&mut list.0, (place, x));
        agenda.send_away(); // nothing may go wrong between this and `come_back()`
        away.wake.notify_all();
        true
    }
    /// A thread that does nothing else. Whenever the card has room, it gets one of the blocks that the processor has not begun with.
    fn wait_for_card<'t>(&'t self, help: &'t Help, agenda: &Agenda<'t>, away: &'t Away<'t>) -> Res {
        raise_priority();
        loop {
            while help.card().is_some_and(Helper::has_room) && agenda.give_away() {}
            let (place, x) = {
                let mut list = lock(&away.list);
                match list.0.pop_front() {
                    Some(next) => next,
                    None if list.1 => return Ok(()),
                    None => {
                        _ = away.wake.wait_timeout(list, Duration::from_millis(2));
                        continue;
                    }
                }
            };
            let done = help.opened().is_some_and(|card| card.finish(place));
            agenda.come_back(|| {
                if !done || !self.check_from_card(help, place, x, agenda, away) {
                    help.failed();
                    self.unsort_here(x, agenda, away);
                }
                Ok(())
            });
        }
    }
    /// Every chain has to end where the next one begins, and every character to be there as often as before. Drivers and the memory of cards
    /// make mistakes, and the checksums of files would only find them when it is too late to do it in another way.
    fn check_from_card<'t>(
        &'t self, help: &'t Help, place: usize, x: &'t SortedBlock<'t>, agenda: &Agenda<'t>, away: &'t Away<'t>,
    ) -> bool {
        let Some(card) = help.opened() else { return false };
        let chains = x.n.div_ceil(bwt::piece_size(x.n, x.starts.len()));
        if !(1..chains).all(|k| card.end(place, k - 1).wrapping_add(1) == x.starts[k]) {
            return false;
        }
        x.check.1.store(CHECKS, Ordering::Relaxed);
        for k in 0..CHECKS {
            agenda.add(move |agenda| {
                {
                    let _span = trace::span("check card");
                    let part = x.n * k / CHECKS..x.n * (k + 1) / CHECKS;
                    let (now, before) =
                        (histogram(&card.text(place)[part.clone()]), histogram(&unsafe { x.sorted.see() }[part]));
                    for (sum, (a, b)) in x.check.0.iter().zip(now.iter().zip(before)) {
                        sum.fetch_add(a.wrapping_sub(b), Ordering::Relaxed);
                    }
                }
                if x.check.1.fetch_sub(1, Ordering::AcqRel) != 1 {
                    return Ok(());
                }
                if x.check.0.iter().all(|sum| sum.load(Ordering::Relaxed) == 0) {
                    self.take_from_card(card, place, x, agenda);
                } else {
                    help.failed();
                    self.unsort_here(x, agenda, away);
                }
                Ok(())
            });
        }
        true
    }
    fn take_from_card<'t>(&'t self, card: &'t dyn Helper, place: usize, x: &'t SortedBlock<'t>, agenda: &Agenda<'t>) {
        unsafe { x.sorted.get() }.release();
        let mut at = 0;
        for p in &x.block.pieces {
            let part = at..at + p.coded as usize;
            at = part.end;
            agenda.add(move |_| {
                if self.needed(p) {
                    self.restore_sorted(p, &card.text(place)[part])?;
                }
                if x.pieces_left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    card.give_back(place);
                }
                Ok(())
            });
        }
    }
}

/// Blocks that the card is working on, with their places there, in the order in which it got them, and whether that was all.
#[derive(Default)]
struct Away<'a> {
    open: AtomicBool,
    list: Mutex<(VecDeque<(usize, &'a SortedBlock<'a>)>, bool)>,
    wake: Condvar,
}
fn is_for_card(symbols: u64) -> bool {
    symbols >= LIMITS.block.load(Ordering::Relaxed)
}
/// How much there is in these groups that a card could help with.
pub fn symbols_for_card(groups: &[Group]) -> u64 {
    let sorted = groups.iter().flat_map(|g| &g.blocks).filter(|b| b.codec == Codec::Sorted);
    sorted.map(Block::content).filter(|n| is_for_card(*n)).sum()
}
/// Tasks that look at a block from the card.
const CHECKS: usize = 4;

struct Coded {
    /// In the payload.
    at: usize,
    size: usize,
    /// Stored as they are.
    plain: bool,
    symbols: Range<usize>,
}
struct SortedBlock<'a> {
    block: &'a Block,
    payload: Handed<Buffer<u8>>,
    n: usize,
    starts: Vec<u32>,
    coded: Vec<Coded>,
    sorted: Handed<Buffer<u8>>,
    text: Handed<Buffer<u8>>,
    parts_left: AtomicUsize,
    pieces_left: AtomicUsize,
    /// Whether the card may have it.
    for_card: bool,
    /// If it comes from there: how much more often every character is there than before, and how many checks are missing.
    check: ([AtomicU32; 256], AtomicUsize),
}

/// Undoes the block sort of a block, then hands its pieces on. Threads that share a cache do it together: the table then
/// stays in that cache, which is several times faster than a block for every thread.
struct Unsorting<'a> {
    d: &'a Decoder<'a>,
    x: &'a SortedBlock<'a>,
    away: &'a Away<'a>,
    /// Made in the beginning, taken away in the end.
    job: Handed<Option<Undoing<'a>>>,
}
struct Undoing<'a> {
    // In this order: the job uses the space.
    job: bwt::InverseJob<'a>,
    _space: Lease<'a, bwt::Workspace>,
}
impl<'a> Team<'a> for Unsorting<'a> {
    fn memory(&self) -> usize {
        bwt::InverseJob::memory(self.x.n, self.d.crowded())
    }
    fn begin(&self) -> Res {
        self.d.job.check()?;
        let (x, n) = (self.x, self.x.n);
        let mut space = self.d.sort_space.take();
        // nobody else has these before this returns
        unsafe {
            let text = x.text.get();
            text.resize(n); // often what another block has just given back
            text.clear_slack();
            let ws: *mut _ = &mut *space;
            let sorted = x.sorted.get().ptr();
            let job = bwt::InverseJob::new(sorted, n, &x.starts, text.mut_ptr(), &mut *ws, self.d.crowded());
            *self.job.get() = Some(Undoing { job, _space: space });
        }
        Ok(())
    }
    fn work(&self) -> Res {
        let _span = trace::span("unsort");
        if let Some(undoing) = unsafe { self.job.see() } {
            undoing.job.work();
        }
        Ok(())
    }
    fn end(&self, agenda: &Agenda<'a>) -> Res {
        let (d, x) = (self.d, self.x);
        // the others are gone
        if let Some(Undoing { job, _space }) = unsafe { self.job.get() }.take() {
            good(job.finish())?;
        }
        unsafe { x.sorted.get() }.release();
        let mut at = 0;
        for p in &x.block.pieces {
            let part = at..at + p.coded as usize;
            at = part.end;
            agenda.add(move |_| {
                if d.needed(p) {
                    // it stays until the last piece is done
                    d.restore_sorted(p, &unsafe { x.text.see() }[part])?;
                }
                if x.pieces_left.fetch_sub(1, Ordering::AcqRel) == 1 {
                    unsafe { x.text.get() }.release();
                }
                Ok(())
            });
        }
        Ok(())
    }
    fn may_go(&self) -> bool {
        card::is_allowed() && self.x.for_card
    }
    fn go(&self, agenda: &Agenda<'a>) -> Res {
        if !self.d.send_to_card(self.x, agenda, self.away) {
            self.d.unsort_here(self.x, agenda, self.away);
        }
        Ok(())
    }
}

// ---- LZ blocks

/// All LZ blocks of one lane; they form a stream of their own.
struct LzLane<'a> {
    d: &'a Decoder<'a>,
    blocks: Vec<LzBlock<'a>>,
    /// The blocks to decode.
    order: Vec<usize>,
    stream: Handed<Buffer<u8>>,
    handing_on: Mutex<HandingOn>,
}
#[derive(Default)]
struct HandingOn {
    /// The first in `order` that has not been handed on.
    next: usize,
    busy: bool,
}
struct LzBlock<'a> {
    /// Among the group's blocks.
    index: usize,
    block: &'a Block,
    /// In the lane.
    at: usize,
    size: usize,
    /// To be decoded.
    take: bool,
    done: OnceLock<Decoded>,
}
struct Decoded {
    /// With the side streams.
    payload: Handed<Buffer<u8>>,
    /// Of every filtered piece, in the payload.
    sides: Vec<Range<usize>>,
    /// From before the block. Nothing is complete without them.
    copies: Handed<Buffer<lz::Sequence>>,
    open: bool,
    /// Its pieces have been handed on already.
    restored: bool,
}
impl<'a> LzLane<'a> {
    /// Finds the blocks that are wanted and the ones they depend on.
    fn new(d: &'a Decoder<'a>, which: Lane) -> Res<Self> {
        let (mut blocks, mut total) = (Vec::new(), 0);
        for (index, block) in d.group.blocks.iter().enumerate() {
            if block.codec == Codec::Lz && block.lane == which {
                let size = block.content() as usize;
                blocks.add(LzBlock { index, block, at: total, size, take: d.needs(block), done: OnceLock::new() });
                total += size;
            }
        }
        let any = blocks.iter().any(|x| x.take);
        let stream = Handed::new(Buffer::with_size(if any { total + SLACK } else { 0 }));
        let mut lane = Self { d, blocks, order: Vec::new(), stream, handing_on: Mutex::default() };
        if any && !d.everything {
            lane.follow_references()?;
        }
        lane.order = heap::gather((0..lane.blocks.len()).filter(|&i| lane.blocks[i].take));
        Ok(lane)
    }
    fn block(&self, k: usize) -> &Block {
        self.blocks[self.order[k]].block
    }
    /// Where a block goes. The blocks of a lane do not overlap.
    fn place(&self, x: &LzBlock) -> *mut u8 {
        unsafe { self.stream.see().ptr().cast_mut().add(x.at) }
    }

    /// To be called once for every block, by any thread. Puts the pieces that can be restored by then on the agenda.
    fn decode(&'a self, k: usize, agenda: &Agenda<'a>) -> Res {
        let x = &self.blocks[self.order[k]];
        if x.done.get().is_some() {
            return self.finish_ready(agenda);
        }
        let mut done = self.decode_one(x)?;
        // Without copies from other blocks it is complete, and this thread has it in its cache. But others may be waiting for
        // it, so its first piece comes last and the rest is for whoever has time.
        done.restored = !done.open;
        let done = x.done.get_or_init(|| done);
        if done.open {
            return self.finish_ready(agenda);
        }
        let mut mine = None;
        let mut alone = true;
        self.each_piece(x, done, |p, main, side| {
            if mine.is_none() {
                mine = Some((p, main, side));
                return;
            }
            agenda.add(move |_| self.d.restore_here(p, main, side));
            alone = false;
        });
        self.finish_ready(agenda)?;
        if let Some((p, main, side)) = mine {
            self.d.restore_here(p, main, side)?;
        }
        if alone {
            unsafe { done.payload.get() }.release();
        }
        Ok(())
    }
    fn decode_one(&self, x: &LzBlock) -> Res<Decoded> {
        let _span = trace::span("lz");
        let payload = self.d.checked(x.index)?;
        let mut r = ByteReader::new(&payload);
        let size = r.number_up_to(payload.len() as u64) as usize;
        let body = r.bytes(if size != 0 { size } else { x.size } as u64);
        let mut sides = Vec::new();
        for _ in x.block.pieces.iter().filter(|p| p.transform & CODE != 0) {
            let side = r.sized();
            let end = payload.len() - r.left();
            sides.add(end - side.len()..end);
        }
        good(r.ok() && r.at_end())?;
        let to = self.place(x);
        let (mut open, mut copies) = (false, Buffer::new());
        if size != 0 {
            PerThread::with(&SPACE, |space| -> Res {
                // One list per thread that keeps its size: growing lists for every block would mean big blocks of memory
                // coming and going, for which all other threads have to wait.
                let list = &mut space.copies;
                list.clear();
                list.make_room_exactly(x.size / 8);
                let (from, before) = (body.as_ptr(), x.at as u64);
                good(unsafe { lz::decode(from, size, to, x.size, before, list, &mut open, &mut space.lz) })?;
                if open {
                    copies = Buffer::copy_of(list);
                }
                Ok(())
            })?;
        } else {
            unsafe { core::ptr::copy_nonoverlapping(body.as_ptr(), to, x.size) };
        }
        Ok(Decoded { payload: Handed::new(payload), sides, copies: Handed::new(copies), open, restored: false })
    }
    /// When only some blocks are wanted, their references lead to the others they depend on. Decodes all of them.
    fn follow_references(&mut self) -> Res {
        // blocks that can be referred to: some have nothing in the lane
        let filled: Vec<usize> = heap::gather((0..self.blocks.len()).filter(|&i| self.blocks[i].size != 0));
        let mut fresh: Vec<usize> = heap::gather((0..self.blocks.len()).filter(|&i| self.blocks[i].take));
        while !fresh.is_empty() {
            self.d.job.pool.each(fresh.len(), Priority::Normal, |k| {
                let x = &self.blocks[fresh[k]];
                let _ = x.done.set(self.decode_one(x)?);
                Ok(())
            })?;
            let mut next = Vec::new();
            for &i in &fresh {
                let copies = match self.blocks[i].done.get_mut() {
                    Some(done) if done.open => core::mem::take(unsafe { done.copies.get() }),
                    _ => continue,
                };
                let (begin, mut pos) = (self.blocks[i].at, self.blocks[i].at);
                for s in &copies[..] {
                    pos += s.literals as usize;
                    let (distance, length) = (s.distance as usize, s.length as usize);
                    if length != 0 && pos - distance < begin {
                        let from = pos - distance;
                        let to = (from + length).min(begin);
                        let first = filled.partition_point(|&k| self.blocks[k].at <= from) - 1;
                        let last = filled.partition_point(|&k| self.blocks[k].at < to);
                        for &k in &filled[first..last] {
                            if !core::mem::replace(&mut self.blocks[k].take, true) {
                                next.add(k);
                            }
                        }
                    }
                    pos += length;
                }
                *unsafe { self.blocks[i].done.get_mut().unwrap().copies.get() } = copies;
            }
            fresh = next;
        }
        Ok(())
    }
    /// Calls f(piece, its bytes, its side stream) for all pieces of a block that are wanted.
    fn each_piece(&'a self, x: &'a LzBlock<'a>, done: &'a Decoded, mut f: impl FnMut(&'a Piece, &'a [u8], &'a [u8])) {
        // Both stay until the last piece is done.
        let mut main: &[u8] = unsafe { core::slice::from_raw_parts(self.place(x), x.size) };
        let payload: &[u8] = unsafe { done.payload.see() };
        let mut sides = done.sides.iter();
        for p in &x.block.pieces {
            let side = if p.transform & CODE != 0 { &payload[sides.next().unwrap().clone()] } else { &[] };
            let part = main.split_off(..p.coded as usize).unwrap();
            if self.d.needed(p) {
                f(p, part, side);
            }
        }
    }
    /// Fills in what blocks have from other blocks and hands their pieces on, strictly in lane order, as far as blocks are
    /// decoded. By one thread, whichever gets there: nearly every block needs the end of the one before it, so several
    /// threads would only wait for each other.
    fn finish_ready(&'a self, agenda: &Agenda<'a>) -> Res {
        let mut s = lock(&self.handing_on);
        if s.busy {
            return Ok(());
        }
        s.busy = true;
        while let Some(&i) = self.order.get(s.next) {
            let x = &self.blocks[i];
            let Some(done) = x.done.get() else { break };
            drop(s);
            // nobody but the thread that is busy here looks at these
            let copies = unsafe { done.copies.get() };
            if done.open {
                let _span = trace::span("resolve");
                unsafe { lz::resolve(self.place(x), x.size, copies) };
            }
            copies.release();
            if !done.restored {
                self.each_piece(x, done, |p, main, side| {
                    agenda.add(move |_| self.d.restore_here(p, main, side));
                });
            }
            s = lock(&self.handing_on);
            s.next += 1;
        }
        s.busy = false;
        Ok(())
    }
}

/// The opposite of `pack_in_parts()`, which only makes a difference if there are several.
pub fn unpack_parts(packed: &[u8]) -> Option<Vec<u8>> {
    if packed.first() != Some(&IN_PARTS) {
        return unpack_small(packed);
    }
    let mut r = ByteReader::new(&packed[1..]);
    let size = r.number_up_to(most_in_parts(packed.len()) as u64);
    let mut out: Vec<u8> = heap::list(size as usize);
    while !r.at_end() {
        let part = unpack_small(r.sized())?;
        let whole = part.len() == METADATA_PART || r.at_end() && part.len() <= METADATA_PART;
        if !r.ok() || !whole || part.is_empty() || part.len() > size as usize - out.len() {
            return None;
        }
        out.extend_from_slice(&part);
    }
    (r.ok() && out.len() as u64 == size).then_some(out)
}
/// The opposite of `pack_small()`.
pub fn unpack_small(packed: &[u8]) -> Option<Vec<u8>> {
    let (&method, rest) = packed.split_first()?;
    if method == 0 {
        return Some(heap::copy_of(rest));
    }
    let mut r = ByteReader::new(rest);
    let n = r.number_up_to(if method == 1 { bwt::MAX_BLOCK } else { lz::MAX_BLOCK } as u64) as usize;
    let start = if method == 1 { r.number_up_to(u32::MAX.into()) as u32 } else { 0 };
    if !r.ok() || n == 0 {
        return None;
    }
    // the coder may look a little past its input
    let mut data = Buffer::copy_of(r.rest());
    data.clear_slack();
    let mut out = Buffer::<u8>::with_size(n);
    let good = unsafe {
        match method {
            1 => {
                let mut sorted = Buffer::<u8>::with_size(n);
                runs::decode(data.ptr(), data.len(), sorted.mut_ptr(), n, &mut runs::Workspace::default()) && {
                    sorted.clear_slack();
                    bwt::inverse(sorted.ptr(), n, &[start], out.mut_ptr(), &mut bwt::Workspace::default())
                }
            }
            2 => {
                let (mut copies, mut open, mut ws) = (Vec::new(), false, lz::Workspace::default());
                lz::decode(data.ptr(), data.len(), out.mut_ptr(), n, 0, &mut copies, &mut open, &mut ws)
            }
            _ => false,
        }
    };
    good.then(|| heap::copy_of(&out))
}

#[cfg(test)]
mod tests {
    use super::super::group::{pack_in_parts, pack_small};
    use super::*;

    #[test]
    fn small_things_come_back() {
        let text = b"what is written down twice is written down twice, and what is written down twice is packed";
        let numbers: Vec<u8> = (0..20_000u32).flat_map(|i| (i * 3).to_le_bytes()).collect();
        for data in [&b""[..], b"x", b"sixteen letters!", text, &text.repeat(50), &numbers, &[7; 5000]] {
            let packed = pack_small(data);
            assert!(packed.len() <= data.len() + 1);
            assert_eq!(unpack_small(&packed).unwrap(), data);
            for i in 0..packed.len().min(200) {
                let mut broken = packed.clone();
                broken[i] ^= 0x55;
                let _ = unpack_small(&broken);
                let _ = unpack_small(&packed[..i]);
            }
        }
    }

    #[test]
    fn metadata_in_parts() {
        let pool = crate::base::pool::Pool::new(4).unwrap();
        let numbers: Vec<u8> = (0..900_000u32).flat_map(|i| (i.wrapping_mul(i) >> 7).to_le_bytes()).collect();
        for n in [0, 100, METADATA_PART, METADATA_PART + 1, 3 * METADATA_PART, numbers.len()] {
            let packed = pack_in_parts(&numbers[..n], &pool).unwrap();
            assert_eq!(packed[0] == IN_PARTS, n > METADATA_PART);
            assert!(unpack_parts(&packed).unwrap() == numbers[..n], "{n} bytes");
            for i in 0..packed.len().min(20) {
                let mut broken = packed.clone();
                broken[i] ^= 0x55;
                let _ = unpack_parts(&broken);
                assert!(n <= METADATA_PART || unpack_parts(&packed[..packed.len() - 1 - i]).is_none());
            }
        }
        // what shrinks more than anything sensible goes out as it is, and nobody may claim that
        let zeros = vec![0; 40 << 20];
        let packed = pack_in_parts(&zeros, &pool).unwrap();
        assert!(packed[0] == 0 && unpack_parts(&packed).unwrap().len() == zeros.len());
        let mut w = crate::base::bytes::ByteWriter::new();
        w.byte(IN_PARTS.into());
        w.number(40 << 20);
        (0..40).for_each(|_| w.sized(&pack_small(&zeros[..METADATA_PART])));
        assert!(unpack_parts(w.data()).is_none());
    }

    #[test]
    fn what_lies_between_slices() {
        // three slices of a stream whose content comes from an earlier group
        let x = Remake { to: 100, size: 300, slices: vec![100, 100], from: 1000, content: 500, ..Default::default() };
        let mut group = Group { held: 5000, raw_size: 1000, opened: 500, remakes: vec![x], ..Default::default() };
        group.repeats = vec![Repeat { to: 1000, from: -700, size: 500 }];
        let far = |offset, size| {
            let mut wanted = Ranges::default();
            wanted.add(offset, size);
            needed(&group, wanted).1.len()
        };
        assert_eq!((far(200, 12), far(312, 12), far(0, 100), far(424, 500)), (0, 0, 0, 0), "the file's own");
        assert_eq!((far(199, 1), far(212, 1), far(300, 40), far(423, 1)), (1, 1, 1, 1), "made again");
    }

    #[test]
    fn stretches_join() {
        let mut r = Ranges::default();
        for (offset, size) in [(10, 5), (30, 5), (15, 5), (50, 0), (28, 2), (100, 10), (90, 100)] {
            r.add(offset, size);
        }
        let all = |a, b| {
            let mut v = Vec::new();
            r.each(a, b - a, |at, n| v.push((at, at + n)));
            v
        };
        assert_eq!(all(0, 1000), [(10, 20), (28, 35), (90, 190)]);
        assert_eq!(all(12, 29), [(12, 20), (28, 29)]);
        assert_eq!(all(20, 28), []);
        for (offset, size, touches) in [(0, 10, false), (0, 11, true), (20, 8, false), (19, 1, true), (34, 0, false)] {
            assert_eq!(r.touches(offset, size), touches, "{offset} {size}");
        }
    }
}
