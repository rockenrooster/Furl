//! What an archive that keeps versions has already, for whoever adds another one.
//!
//! Within a job `Earlier` knows pieces of about a kilobyte of everything that groups have had so far. For all that an archive may have
//! gathered in years that would be far too many, so it only keeps fingerprints of larger pieces, and only of files that have such. They
//! find what is unchanged in large files, and what has moved. What has changed in between, and all small files, are compared with their
//! older selves: these are read from the archive and cut into small pieces, and then everything goes on as if they had just gone by.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};

use super::container::Container;
use super::contents::{Request, Target};
use super::crypto::random;
use super::decode::Ranges;
use super::earlier::{Knife, Known, Piece, cut_by};
use super::group::{FilePart, Job, RawBytes};
use super::index::{Group, Item, MOST_RAW, Repeat, any_between, group_at};
use super::ledger::Sheet;
use super::progress::Status;
use super::read::{Kept, decode_items, restore};
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::fold_multiply;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::sha256::sha256;
use crate::base::{Fault, Res, trace};
use crate::{Phase, StopToken};

/// Of the pieces that an archive remembers, on average.
const AVERAGE: usize = 64 << 10;
/// Smaller files have none. They are found by their size and checksum, and compared.
const LEAST: u64 = AVERAGE as u64;
/// Large files are cut at multiples of this as well, so that many threads can do it.
const STEP: u64 = 4 << 20;

/// The first 24 bytes of SHA-256. Nobody can make two contents that have the same.
type Digest = [u64; 3];
fn digest(bytes: &[u8]) -> Digest {
    let d = sha256(bytes);
    core::array::from_fn(|i| u64::from_le_bytes(d[8 * i..8 * i + 8].try_into().unwrap()))
}

/// A piece that the archive remembers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Print {
    pub digest: Digest,
    /// Where it lies among all that groups have. It is its group's own from the first byte to the last.
    pub at: u64,
    pub size: u32,
}
impl Print {
    pub fn end(&self) -> u64 {
        self.at + u64::from(self.size)
    }
}
/// They are in the order of their places.
pub fn write_prints(all: &[Print]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    w.number(all.len() as u64);
    let mut last = 0;
    for p in all {
        w.number(p.at - last);
        last = p.end();
    }
    all.iter().for_each(|p| w.number(p.size.into()));
    all.iter().flat_map(|p| p.digest).for_each(|x| w.fixed64(x));
    w.into_data()
}
/// `after`: where the ones end that are known already.
fn read_prints(data: &[u8], after: u64, out: &mut Vec<Print>) -> Option<()> {
    let mut r = ByteReader::new(data);
    let count = r.number_up_to(data.len() as u64 / 26) as usize;
    let first = out.len();
    out.stretch(first + count, Print { digest: [0; 3], at: 0, size: 0 });
    let new = &mut out[first..];
    new.iter_mut().for_each(|p| p.at = r.number_up_to(MOST_RAW));
    let mut last = 0;
    for p in &mut *new {
        p.size = r.number_up_to(16 * AVERAGE as u64) as u32;
        p.at += last;
        last = p.end();
    }
    new.iter_mut().for_each(|p| p.digest = core::array::from_fn(|_| r.fixed64()));
    let good = new.first().is_none_or(|p| p.at >= after) && last <= MOST_RAW && r.ok() && r.at_end();
    good.then_some(())
}

/// All fingerprints of an archive, and a table to find them.
#[derive(Default)]
pub struct Prints {
    pub all: Vec<Print>,
    /// How many of them stand on each sheet that can be read.
    pub counts: Vec<usize>,
    /// The numbers of the others. Nobody needs what stands there: without it, something may only be stored a second time. So they go when the list is written again.
    lost: Vec<usize>,
    /// Numbers plus 1; 0 is free. Nobody who makes an archive knows in which order it is filled.
    table: Vec<u32>,
    key: [u64; 2],
    /// Beginnings and ends of the places where they can be wrong, see `Group::unsure`.
    unsure: Vec<(u64, u64)>,
}
impl Prints {
    pub fn load(c: &Container) -> Res<Self> {
        let _span = trace::span("(load fingerprints)");
        let mut x = Self::default();
        let Some(book) = &c.book else { return Ok(x) };
        for (i, sheet) in book.ledger.prints.iter().enumerate() {
            let before = x.all.len();
            match x.load_sheet(c, sheet) {
                Err(fault) if fault.is_damage() => {
                    x.all.truncate(before);
                    x.lost.add(i);
                }
                done => done?,
            }
        }
        let mut key = [0; 16];
        random(&mut key)?;
        x.key = key.as_chunks().0.iter().map(|k| u64::from_le_bytes(*k)).collect::<Vec<_>>().try_into().unwrap();
        x.table = heap::zeros((2 * x.all.len()).next_power_of_two());
        for (i, p) in x.all.iter().enumerate() {
            // the last one counts, so that a wrong one does not hide the right one that has come later
            let slot = x.slot_of(&p.digest);
            x.table[slot] = i as u32 + 1;
        }
        x.unsure = heap::gather(c.index.groups.iter().filter_map(Group::unsure));
        Ok(x)
    }
    /// The place in the table of the one with this digest, or where it would be.
    fn slot_of(&self, digest: &Digest) -> usize {
        let mask = self.table.len() - 1;
        let mut slot = fold_multiply(digest[0] ^ self.key[0], digest[1] ^ self.key[1]) as usize & mask;
        while let Some(i) = self.table[slot].checked_sub(1)
            && self.all[i as usize].digest != *digest
        {
            slot = (slot + 1) & mask;
        }
        slot
    }
    fn load_sheet(&mut self, c: &Container, sheet: &Sheet) -> Res {
        let data = c.read_sheet(sheet)?;
        let before = self.all.len();
        let after = self.all.last().map_or(0, Print::end);
        read_prints(&data, after, &mut self.all).ok_or(Fault::Damaged)?;
        // Whoever copies from there relies on it that all of it is a group's own.
        let groups = &c.index.groups;
        let is_own = |p: &Print| {
            let Some(g) = group_at(groups, p.at).filter(|g| p.end() <= groups[*g].held_end()) else { return false };
            let (from, to) = (p.at - groups[g].held, p.end() - groups[g].held);
            let mut whole = false;
            each_own(groups, g, from, to, &mut |s| whole = (s.group, s.from, s.size) == (g, from, to - from));
            whole
        };
        if !self.all[before..].iter().all(is_own) {
            return Err(Fault::Damaged);
        }
        self.counts.add(self.all.len() - before);
        Ok(())
    }
    /// Leaves only the sheets in the ledger that can be read. True if some went.
    pub fn drop_lost(&self, sheets: &mut Vec<Sheet>) -> bool {
        let mut i = 0;
        sheets.retain(|_| {
            i += 1;
            !self.lost.contains(&(i - 1))
        });
        !self.lost.is_empty()
    }
    fn find(&self, digest: &Digest, size: u32) -> Option<u64> {
        if self.table.is_empty() {
            return None;
        }
        let found = self.table[self.slot_of(digest)].checked_sub(1).map(|i| &self.all[i as usize]);
        found.filter(|p| p.size == size).map(|p| p.at)
    }
}

/// A file, or the part of it that lies in the group, and what is known about it before it is looked at.
pub struct NewPart {
    pub at: FilePart,
    /// Its older self in the stream, if there was one: beginning and size.
    pub older: Option<(u64, u64)>,
    /// If this is the whole file: its size and checksum.
    pub whole: Option<(u64, u64)>,
    /// Whether the file ends with it.
    pub ends: bool,
}
/// A piece of a file that is new to the archive: in the group.
#[derive(Clone, Copy)]
pub struct NewPrint {
    pub digest: Digest,
    pub at: u64,
    pub size: u32,
}
/// A piece of a file, and where the archive has it among all that groups have.
type Found = (NewPrint, Option<u64>);
/// A stretch of the group whose content lies elsewhere already.
struct Run {
    at: u64,
    size: u64,
    /// Among all that groups have.
    place: u64,
}
/// A stretch of an older file, and which group has it as its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Segment {
    /// In the file.
    at: u64,
    size: u64,
    group: usize,
    /// In that group.
    from: u64,
}
/// What a group does not have to store.
#[derive(Default)]
pub struct Compared {
    /// Copies from older groups. Sorted; they do not overlap.
    pub copies: Vec<Repeat>,
    /// Pieces that other files may have as well.
    pub known: Vec<Known>,
    /// What the archive has to remember of the rest.
    pub new: Vec<NewPrint>,
}
/// Who does the work.
#[derive(Clone, Copy)]
pub struct Hands<'a> {
    pub pool: &'a Pool,
    pub stop: &'a StopToken,
    pub priority: Priority,
}

pub struct Older<'a> {
    /// None if there is no archive yet.
    c: Option<&'a Container>,
    prints: OnceLock<Res<Prints>>,
    /// Contents of whole files, by size and checksum, and where they lie in the stream.
    same: HashMap<(u64, u64), u64>,
    /// Beginnings of those that the new version has already. No two files of a version lie at the same place.
    taken: Mutex<HashSet<u64>>,
    /// A file that still has to be read may need its own previous copy if reading fails.
    reserved: HashSet<u64>,
}
impl<'a> Older<'a> {
    pub fn new(c: Option<&'a Container>) -> Self {
        Self { c, prints: OnceLock::new(), same: HashMap::new(), taken: Mutex::default(), reserved: HashSet::new() }
    }
    pub fn reserve(&mut self, start: u64) {
        self.reserved.make_room();
        self.reserved.insert(start);
    }
    pub fn reserved(&self, start: u64) -> bool {
        self.reserved.contains(&start)
    }
    /// Whether the new version has a file there already.
    pub fn taken(&mut self, start: u64) -> bool {
        self.taken.get_mut().unwrap_or_else(|e| e.into_inner()).contains(&start)
    }
    /// The new version has this file as it is.
    pub fn takes(&mut self, x: &Item) {
        if !x.folder && x.size != 0 {
            let taken = self.taken.get_mut().unwrap_or_else(|e| e.into_inner());
            taken.make_room();
            taken.insert(x.start);
        }
    }
    pub fn groups(&self) -> &'a [Group] {
        self.c.map_or(&[], |c| &c.index.groups)
    }
    /// A file that some version has.
    pub fn knows(&mut self, x: &Item) {
        if !x.folder && x.size != 0 {
            self.same.make_room();
            self.same.entry((x.size, x.checksum)).or_insert(x.start);
        }
    }
    /// Reads all fingerprints if nobody has done that yet.
    pub fn prints(&self) -> Res<&Prints> {
        let load = || crate::base::pool::attempt(|| self.c.map_or(Ok(Prints::default()), Prints::load));
        self.prints.get_or_init(load).as_ref().map_err(Clone::clone)
    }
    pub fn into_prints(self) -> Option<Prints> {
        self.prints.into_inner().and_then(Res::ok)
    }

    /// Finds files that some version has as a whole, under whatever name: where they begin in the stream. The new version can have them
    /// from there. Size and checksum say which these may be, but only a comparison tells.
    pub fn find_whole(&self, raw: RawBytes, parts: &[NewPart], hands: Hands) -> Res<Vec<Option<u64>>> {
        let mut found = heap::filled(None, parts.len());
        let Some(c) = self.c else { return Ok(found) };
        let mut maybe: Vec<(u64, usize)> = Vec::new();
        {
            let mut taken = lock(&self.taken);
            for (i, p) in parts.iter().enumerate() {
                if let Some(&start) = p.whole.and_then(|w| self.same.get(&w)).filter(|start| !taken.contains(start)) {
                    if self.reserved(start) && p.older.is_none_or(|(own, _)| own != start) {
                        continue;
                    }
                    taken.make_room();
                    taken.insert(start);
                    maybe.add((start, i));
                }
            }
        }
        if maybe.is_empty() {
            return Ok(found);
        }
        maybe.sort_unstable();
        let mut end = 0;
        maybe.retain(|&(start, i)| start >= core::mem::replace(&mut end, start.saturating_add(parts[i].at.size)));
        let items: Vec<Item> = heap::gather(maybe.iter().map(|&(start, i)| {
            let (size, checksum) = parts[i].whole.unwrap();
            Item { start, size, checksum, ..Default::default() }
        }));
        let files: Vec<&[u8]> = heap::gather(maybe.iter().map(|&(_, i)| {
            let at = &parts[i].at;
            unsafe { raw.part(at.offset as usize, at.size as usize) }
        }));
        struct Compare<'a>(&'a [&'a [u8]], Vec<AtomicBool>);
        impl Target for Compare<'_> {
            unsafe fn write(&self, i: u32, offset: u64, data: &[u8]) -> Res {
                let new = &self.0[i as usize][offset as usize..];
                if new.get(..data.len()) != Some(data) {
                    self.1[i as usize].store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            fn close(&self, i: u32, good: bool) -> Res {
                self.1[i as usize].fetch_or(!good, Ordering::Relaxed);
                Ok(())
            }
        }
        let compare = Compare(&files, heap::gather(files.iter().map(|_| AtomicBool::new(false))));
        let status = Status::new(Phase::Testing, hands.stop);
        let job = Job { pool: hands.pool, stop: hands.stop, bytes_done: &status.bytes_done };
        let all = heap::gather(0..items.len() as u32);
        let request = Request { items: all, target: &compare, job, status: &status, limit: None };
        let good = match decode_items(c, &items, false, request) {
            Ok(()) => true,
            Err(e @ (Fault::Cancelled | Fault::NoMemory)) => return Err(e),
            // Something there is damaged. Then nobody relies on any of it.
            Err(_) => false,
        };
        for (&(start, i), other) in maybe.iter().zip(&compare.1) {
            if good && !other.load(Ordering::Relaxed) {
                found[i] = Some(start);
            } else {
                self.let_go(start);
            }
        }
        Ok(found)
    }
    /// The new version does not have this one after all.
    pub fn let_go(&self, start: u64) {
        lock(&self.taken).remove(&start);
    }
    /// Finds out what the archive has of some files of a group that begins at `held` among all that groups have. `pieces` are the
    /// small ones that they have been cut into.
    pub fn compare(
        &self, raw: RawBytes, held: u64, parts: &[NewPart], pieces: &[Vec<Piece>], knife: &Knife, hands: Hands,
    ) -> Res<Compared> {
        let (runs, new) = self.find_large_pieces(raw, parts, hands)?;
        let mut out = Compared { new, ..Default::default() };
        let groups = self.groups();
        if groups.is_empty() {
            return Ok(out);
        }
        // what is there already does not have to be read from the archive
        let mut there: Vec<(u64, u64)> = heap::gather(runs.iter().map(|r| (r.place, r.place + r.size)));
        there.sort_unstable();
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        let (mut open, mut contents) = (Vec::new(), Vec::new());
        for p in parts {
            let mine = &runs[runs.partition_point(|r| r.at < p.at.offset)..];
            let mine = &mine[..mine.partition_point(|r| r.at < p.at.offset + p.at.size)];
            if mine.iter().map(|r| r.size).sum::<u64>() == p.at.size {
                continue;
            }
            let same = p.whole.and_then(|w| self.same.get(&w).map(|start| (*start, w.0)));
            let mut segments = Vec::new();
            let mut add = |s: Segment, is_content: bool| {
                without(&there, groups[s.group].held, s, &mut |s| {
                    note(&mut wanted, s.group, s.from, s.size);
                    if is_content { &mut contents } else { &mut segments }.add(s);
                });
            };
            let older = same.or(p.older);
            if let Some((start, size)) = older {
                // something may have come in or gone in front of it
                const MARGIN: u64 = 1 << 20;
                let from = p.at.file_offset.saturating_sub(MARGIN).min(size);
                let to = (p.at.file_offset + p.at.size + MARGIN).min(size);
                self.each_segment(start, from, to, &mut add);
            }
            each_neighbour(groups, &p.at, mine, &mut |s| add(s, false));
            segments.sort_unstable_by_key(|s| s.at);
            let size = older.map_or(0, |x| x.1);
            if !segments.is_empty() {
                open.add(OldFile { new: p, size, runs: mine, segments });
            }
        }
        // Where there is damage nobody should copy from. The new files are stored as a whole, as if they were the first ones.
        let old = Restored::new(self.c.unwrap(), wanted, hands)?;
        let pieces: Vec<&Piece> = heap::gather(pieces.iter().flatten());
        let mut found: Vec<Vec<Repeat>> = heap::gather(open.iter().map(|_| Vec::new()));
        hands.pool.each_of(&mut found, hands.priority, |i, found| {
            let _span = trace::span("compare");
            *found = open[i].compare(raw, held, &pieces, knife, &old);
            Ok(())
        })?;
        let from_run = |r: &Run| Repeat { to: r.at, from: r.place as i64 - held as i64, size: r.size };
        out.copies.add_each(runs.iter().map(from_run));
        out.copies.add_each(found.into_iter().flatten());
        out.copies.sort_unstable_by_key(|c| c.to);
        let mut next = out.copies.iter().peekable();
        for p in pieces {
            while next.next_if(|c| c.end() <= p.at()).is_some() {}
            if let Some(c) = next.peek().filter(|c| c.to <= p.at() && p.end() <= c.end()) {
                out.known.add(Known::as_in(p, (held as i64 + c.from) as u64 + (p.at() - c.to)));
            }
        }
        out.known.add_each(old.cut(&contents, knife, hands)?);
        Ok(out)
    }

    /// The same for contents of files that are packed, which have no older selves. `pieces` are those that they have been cut into; all of it counts
    /// from the beginning of the contents.
    pub fn compare_contents(
        &self, contents: RawBytes, streams: &[FilePart], pieces: &[Vec<Piece>], hands: Hands,
    ) -> Res<Compared> {
        let parts: Vec<NewPart> =
            heap::gather(streams.iter().map(|at| NewPart { at: *at, older: None, whole: None, ends: true }));
        let (runs, new) = self.find_large_pieces(contents, &parts, hands)?;
        let mut out = Compared { new, ..Default::default() };
        let mut next = runs.iter().peekable();
        for p in pieces.iter().flatten() {
            while next.next_if(|r| r.at + r.size <= p.at()).is_some() {}
            if let Some(r) = next.peek().filter(|r| r.at <= p.at() && p.end() <= r.at + r.size) {
                out.known.add(Known::as_in(p, r.place + (p.at() - r.at)));
            }
        }
        Ok(out)
    }

    fn find_large_pieces(&self, raw: RawBytes, parts: &[NewPart], hands: Hands) -> Res<(Vec<Run>, Vec<NewPrint>)> {
        let mut slices: Vec<(u64, u64)> = Vec::new();
        for p in parts.iter().filter(|p| p.at.size >= LEAST) {
            let mut at = 0;
            while at < p.at.size {
                let n = (STEP - (p.at.file_offset + at) % STEP).min(p.at.size - at);
                slices.add((p.at.offset + at, n));
                at += n;
            }
        }
        if slices.is_empty() {
            return Ok(Default::default());
        }
        let prints = self.prints()?;
        let mut found: Vec<Vec<Found>> = heap::gather(slices.iter().map(|_| Vec::new()));
        hands.pool.each_of(&mut found, hands.priority, |i, found| {
            let _span = trace::span("large fingerprints");
            let (begin, size) = slices[i];
            let bytes = unsafe { raw.part(begin as usize, size as usize) };
            cut_by(AVERAGE, bytes, |from, to| {
                let (digest, size) = (digest(&bytes[from..to]), (to - from) as u32);
                found.add((NewPrint { digest, at: begin + from as u64, size }, prints.find(&digest, size)));
            });
            Ok(())
        })?;
        self.leave_out_wrong(&mut found, raw, hands)?;
        let (mut runs, mut new) = (Vec::<Run>::new(), Vec::new());
        let starts = |place: u64| self.groups().binary_search_by_key(&place, |g| g.held).is_ok();
        let is_file = |at: u64| parts.binary_search_by_key(&at, |p| p.at.offset).is_ok();
        for (p, place) in found.into_iter().flatten() {
            let Some(place) = place else {
                new.add(p);
                continue;
            };
            match runs.last_mut() {
                // it lies in one group and belongs to one file
                Some(r) if r.at + r.size == p.at && r.place + r.size == place && !starts(place) && !is_file(p.at) => {
                    r.size += u64::from(p.size);
                }
                _ => runs.add(Run { at: p.at, size: p.size.into(), place }),
            }
        }
        Ok((runs, new))
    }

    /// Up to Furl 1.7.1 a fingerprint could stay although the place that it tells of had got other contents, see `Group::unsure`. Nothing about it says so. So where that is possible, what the archive has there is compared before anybody relies on it.
    fn leave_out_wrong(&self, found: &mut [Vec<Found>], raw: RawBytes, hands: Hands) -> Res {
        let (groups, unsure) = (self.groups(), &self.prints()?.unsure);
        let look = |p: &NewPrint, place: &Option<u64>| -> Option<Segment> {
            let place = place.filter(|at| any_between(unsure, *at, at + u64::from(p.size)))?;
            let group = group_at(groups, place)?;
            Some(Segment { at: p.at, size: p.size.into(), group, from: place - groups[group].held })
        };
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        for s in found.iter().flatten().filter_map(|(p, place)| look(p, place)) {
            note(&mut wanted, s.group, s.from, s.size);
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let there = Restored::new(self.c.unwrap(), wanted, hands)?;
        for (p, place) in found.iter_mut().flatten() {
            if let Some(s) = look(p, place)
                && there.bytes(&s) != Some(unsafe { raw.part(p.at as usize, p.size as usize) })
            {
                *place = None;
            }
        }
        Ok(())
    }

    /// Calls f(segment, whether it is a content) for what some group has of an older file between two places in it. `start`: where the
    /// file begins in the stream. What was packed in there lies behind the files of its group; these come as contents.
    fn each_segment(&self, start: u64, from: u64, to: u64, f: &mut impl FnMut(Segment, bool)) {
        let groups = self.groups();
        let (from, to) = (start + from, start + to);
        let first = groups.partition_point(|g| g.end() <= from);
        for (g, x) in groups.iter().enumerate().skip(first).take_while(|(_, x)| x.start < to) {
            let (a, b) = (from.max(x.start) - x.start, to.min(x.end()) - x.start);
            each_own(groups, g, a, b, &mut |s| f(Segment { at: x.start + s.at - start, ..s }, false));
            let i = x.remakes.partition_point(|m| m.end() <= a);
            for m in x.remakes[i..].iter().take_while(|m| m.to < b) {
                for (at, size) in m.needs().into_iter().filter(|x| x.1 != 0) {
                    each_own(groups, g, at, at + size, &mut |s| f(s, true));
                }
            }
        }
    }
}

pub fn note(wanted: &mut Vec<(usize, Ranges)>, g: usize, from: u64, size: u64) {
    let i = wanted.partition_point(|x| x.0 < g);
    if wanted.get(i).is_none_or(|x| x.0 != g) {
        wanted.make_room(1);
        wanted.insert(i, (g, Ranges::default()));
    }
    wanted[i].1.add(from, size);
}
/// Calls f for what lies beside the large pieces of a file that are known, wherever that is: most likely the file goes on in the same way,
/// at least for a while. `at` is no place in an older file then, but far behind the end of all.
fn each_neighbour(groups: &[Group], file: &FilePart, runs: &[Run], f: &mut impl FnMut(Segment)) {
    const MOST: u64 = 1 << 20;
    let mut at = 1 << 61;
    let mut beside = |place: u64, before: u64, behind: u64| {
        let Some(g) = group_at(groups, place) else { return };
        // what follows files and contents are only notes about packers
        let (held, end) = (groups[g].held, groups[g].notes_begin());
        let from = place - held;
        let (a, b) = (from.saturating_sub(before), (from + behind).min(end));
        each_own(groups, g, a, b, &mut |s| f(Segment { at: at + (s.at - a), ..s }));
        at += 2 * MOST; // apart from the next one
    };
    let mut end = file.offset;
    for (i, r) in runs.iter().enumerate() {
        let gap = (r.at - end).min(MOST);
        if gap != 0 {
            if let Some(last) = i.checked_sub(1).map(|i| &runs[i]) {
                beside(last.place + last.size - 1, 0, gap + 1);
            }
            beside(r.place, gap, 0);
        }
        end = r.at + r.size;
    }
    let gap = (file.offset + file.size - end).min(MOST);
    if let Some(last) = runs.last().filter(|_| gap != 0) {
        beside(last.place + last.size - 1, 0, gap + 1);
    }
}
/// The parts of a segment that are not `there`: a sorted list of beginnings and ends among all that groups have. `held`: where its group
/// begins.
fn without(there: &[(u64, u64)], held: u64, s: Segment, f: &mut impl FnMut(Segment)) {
    let end = held + s.from + s.size;
    let mut at = held + s.from;
    let mut part = |a: u64, b: u64| {
        if a < b {
            let skip = a - held - s.from;
            f(Segment { at: s.at + skip, size: b - a, from: s.from + skip, ..s });
        }
    };
    for &(a, b) in there[there.partition_point(|x| x.1 <= at)..].iter().take_while(|x| x.0 < end) {
        part(at, a);
        at = at.max(b);
    }
    part(at, end);
}
/// Calls f for everything between two places in a group that is its own, and for what lies there as a copy from another group, where that
/// one has it. `at` is the place in this group. Holes are left out.
fn each_own(groups: &[Group], g: usize, from: u64, to: u64, f: &mut impl FnMut(Segment)) {
    let x = &groups[g];
    let mut at = from;
    let first = x.repeats.partition_point(|c| c.end() <= from);
    for c in x.repeats[first..].iter().take_while(|c| c.to < to).filter(|c| c.is_far() || c.is_hole()) {
        if at < c.to {
            f(Segment { at, size: c.to - at, group: g, from: at });
        }
        let (a, b) = (at.max(c.to), to.min(c.end()));
        if c.is_far() && a < b {
            let place = x.source_of(c) + (a - c.to);
            if let Some(source) = group_at(groups, place) {
                f(Segment { at: a, size: b - a, group: source, from: place - groups[source].held });
            }
        }
        at = at.max(c.end());
    }
    if at < to {
        f(Segment { at, size: to - at, group: g, from: at });
    }
}

/// Stretches of older groups, in memory once more.
struct Restored<'a> {
    groups: &'a [Group],
    wanted: Vec<(usize, Ranges)>,
    /// None where there is damage.
    kept: Vec<Option<Kept>>,
}
impl<'a> Restored<'a> {
    fn new(c: &'a Container, wanted: Vec<(usize, Ranges)>, hands: Hands) -> Res<Self> {
        let groups = &c.index.groups[..];
        let mut kept = heap::list(wanted.len());
        for (g, which) in &wanted {
            let not_counted = AtomicU64::new(0);
            let job = Job { pool: hands.pool, stop: hands.stop, bytes_done: &not_counted };
            kept.push(match restore(c, &groups[*g], which, job, false) {
                Ok(x) => Some(x),
                Err(e @ (Fault::Cancelled | Fault::NoMemory)) => return Err(e),
                Err(_) => None,
            });
        }
        Ok(Self { groups, wanted, kept })
    }
    fn bytes(&self, s: &Segment) -> Option<&[u8]> {
        let i = self.wanted.binary_search_by_key(&s.group, |x| x.0).ok()?;
        self.kept[i].as_ref()?.bytes(self.groups[s.group].held + s.from, s.size as usize)
    }
    /// Cuts segments into small pieces.
    fn cut(&self, all: &[Segment], knife: &Knife, hands: Hands) -> Res<Vec<Known>> {
        let mut known: Vec<Vec<Known>> = heap::gather(all.iter().map(|_| Vec::new()));
        hands.pool.each_of(&mut known, hands.priority, |i, known| {
            let _span = trace::span("fingerprints");
            let s = &all[i];
            let place = self.groups[s.group].held + s.from;
            let mut pieces = Vec::new();
            for (k, part) in self.bytes(s).unwrap_or(&[]).chunks(Knife::STEP).enumerate() {
                knife.cut(part, (k * Knife::STEP) as u64, &mut pieces);
            }
            known.add_each(pieces.iter().map(|p| Known::as_in(p, place + p.at())));
            Ok(())
        })?;
        Ok(heap::joined(&known))
    }
}

/// What is shorter is not worth a copy.
pub const SHORTEST: u64 = 128;
/// A file, or a part of it, and its older self.
struct OldFile<'a> {
    new: &'a NewPart,
    /// Of the older one.
    size: u64,
    /// What is known of the new one. Sorted.
    runs: &'a [Run],
    /// What there is of the older one, as far as it is wanted. Sorted.
    segments: Vec<Segment>,
}
/// Bytes of an older file that lie side by side, whoever has them.
struct Stretch {
    at: u64,
    begin: usize,
    size: usize,
}
impl OldFile<'_> {
    /// Finds everything that both have, up to the last byte: large pieces of the new one that the old one has as well are followed in both
    /// directions, and so are both ends.
    fn compare(&self, raw: RawBytes, held: u64, pieces: &[&Piece], knife: &Knife, old: &Restored) -> Vec<Repeat> {
        let mut bytes: Vec<u8> = heap::list(self.segments.iter().map(|s| s.size as usize).sum());
        let mut stretches: Vec<Stretch> = Vec::new();
        for s in &self.segments {
            let Some(data) = old.bytes(s) else { continue };
            match stretches.last_mut() {
                Some(x) if x.at + x.size as u64 == s.at => x.size += data.len(),
                _ => stretches.add(Stretch { at: s.at, begin: bytes.len(), size: data.len() }),
            }
            bytes.add_all(data);
        }
        let mut places: HashMap<Digest2, (usize, usize)> = HashMap::new();
        let mut cut = Vec::new();
        for (i, x) in stretches.iter().enumerate() {
            cut.clear();
            for (k, part) in bytes[x.begin..x.begin + x.size].chunks(Knife::STEP).enumerate() {
                knife.cut(part, (k * Knife::STEP) as u64, &mut cut);
            }
            for p in &cut {
                places.make_room();
                places.entry(p.print()).or_insert((i, p.at() as usize));
            }
        }
        let new = &self.new.at;
        let file = unsafe { raw.part(new.offset as usize, new.size as usize) };
        let mut matches: Vec<(u64, u64, u64)> = Vec::new(); // in the new file, in the old one, size; the first one from the part's beginning on
        // between what is known already
        let ends = self.runs.iter().map(|r| r.at).chain([new.offset + new.size]);
        let begins = [new.offset].into_iter().chain(self.runs.iter().map(|r| r.at + r.size));
        for (begin, end) in begins.zip(ends).filter(|(begin, end)| begin < end) {
            let (mut at, end) = ((begin - new.offset) as usize, (end - new.offset) as usize);
            let mut follow = |at: &mut usize, x: &Stretch, to: usize, from: usize| {
                let old = &bytes[x.begin..x.begin + x.size];
                let before = same_before(&file[*at..to], &old[..from]);
                let behind = same_behind(&file[to..end], &old[from..]);
                if (before + behind) as u64 >= SHORTEST {
                    matches.add(((to - before) as u64, x.at + (from - before) as u64, (before + behind) as u64));
                    *at = to + behind;
                }
            };
            if new.file_offset == 0
                && at == 0
                && let Some(x) = stretches.first().filter(|x| x.at == 0)
            {
                follow(&mut at, x, 0, 0);
            }
            // what the end has in common comes last, but goes before all that lies in between
            let last = stretches.last().filter(|x| x.at + x.size as u64 == self.size && self.new.ends);
            let tail = last
                .filter(|_| end == file.len())
                .map_or(0, |x| same_before(&file[at..end], &bytes[x.begin..x.begin + x.size]));
            for p in &pieces[pieces.partition_point(|p| p.at() < begin)..] {
                let to = (p.at() - new.offset) as usize;
                if p.end() > new.offset + (end - tail) as u64 {
                    break;
                }
                if to >= at
                    && let Some(&(i, from)) = places.get(&p.print())
                {
                    follow(&mut at, &stretches[i], to, from);
                }
            }
            if tail != 0 && at < end {
                let x = last.unwrap();
                follow(&mut at, x, end, x.size);
            }
        }
        // where the old bytes are indeed
        let mut copies = Vec::new();
        for (to, from, size) in matches {
            let first = self.segments.partition_point(|s| s.at + s.size <= from);
            for s in self.segments[first..].iter().take_while(|s| s.at < from + size) {
                let (a, b) = (from.max(s.at), (from + size).min(s.at + s.size));
                let place = old.groups[s.group].held + s.from + (a - s.at);
                let c = Repeat { to: new.offset + to + (a - from), from: place as i64 - held as i64, size: b - a };
                if c.size >= SHORTEST {
                    copies.add(c);
                }
            }
        }
        copies
    }
}
type Digest2 = [u64; 2];
fn same_behind(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let words = a[..n].as_chunks::<8>().0.iter().zip(b[..n].as_chunks::<8>().0).take_while(|(a, b)| a == b).count();
    8 * words + a[8 * words..n].iter().zip(&b[8 * words..n]).take_while(|(a, b)| a == b).count()
}
fn same_before(a: &[u8], b: &[u8]) -> usize {
    let n = a.len().min(b.len());
    let (a, b) = (&a[a.len() - n..], &b[b.len() - n..]);
    let words =
        a.as_rchunks::<8>().1.iter().rev().zip(b.as_rchunks::<8>().1.iter().rev()).take_while(|(a, b)| a == b).count();
    let (a, b) = (&a[..n - 8 * words], &b[..n - 8 * words]);
    8 * words + a.iter().rev().zip(b.iter().rev()).take_while(|(a, b)| a == b).count()
}

#[cfg(test)]
mod tests {
    use super::super::index::{Remake, Repeat};
    use super::*;

    #[test]
    fn prints_come_back() {
        let all: Vec<Print> =
            (0..1000u64).map(|i| Print { digest: [i, i * i, !i], at: i * 100_000, size: 70_000 + i as u32 }).collect();
        let mut back = Vec::new();
        read_prints(&write_prints(&all[..400]), 0, &mut back).unwrap();
        read_prints(&write_prints(&all[400..]), back.last().unwrap().end(), &mut back).unwrap();
        assert_eq!(back, all);
        assert!(read_prints(&write_prints(&all[..10]), 1, &mut Vec::new()).is_none(), "before the end of others");
        let packed = write_prints(&all[..10]);
        assert!((0..packed.len()).all(|n| read_prints(&packed[..n], 0, &mut Vec::new()).is_none()));
    }

    #[test]
    fn whose_it_is() {
        let c = |to, from, size| Repeat { to, from, size };
        let group = |start, repeats: &[Repeat]| Group {
            start,
            held: start,
            raw_size: 1000,
            repeats: repeats.to_vec(),
            ..Default::default()
        };
        let far = [c(100, -900, 50), c(150, 150, 50), c(300, 0, 100), c(900, -100, 100)];
        let mut groups = [group(0, &[]), group(1000, &far)];
        let s = |at, group, from, size| Segment { at, size, group, from };
        let own = |groups: &[Group], g, from, to| {
            let mut all = Vec::new();
            each_own(groups, g, from, to, &mut |s| all.push(s));
            all
        };
        assert_eq!(own(&groups, 0, 10, 20), [s(10, 0, 10, 10)]);
        // a far copy, a hole, a copy within the group, a far copy at the end
        let all = [s(0, 1, 0, 100), s(100, 0, 100, 50), s(200, 1, 200, 700), s(900, 0, 900, 100)];
        assert_eq!(own(&groups, 1, 0, 1000), all);
        assert_eq!(own(&groups, 1, 120, 210), [s(120, 0, 120, 30), s(200, 1, 200, 10)]);
        assert_eq!(own(&groups, 1, 160, 190), []);
        // a file in the stream, and what was packed in there
        groups[1].opened = 500;
        groups[1].remakes = vec![Remake { to: 150, size: 50, from: 1100, content: 200, ..Default::default() }];
        let c = Container::for_tests(groups.to_vec());
        let mut all = Vec::new();
        Older::new(Some(&c)).each_segment(980, 10, 240, &mut |s, content| all.push((s, content)));
        let expected = [
            (s(10, 0, 990, 10), false),
            (s(20, 1, 0, 100), false),
            (s(120, 0, 100, 50), false),
            (s(220, 1, 200, 20), false),
        ];
        assert_eq!((&all[..4], &all[4..]), (&expected[..], &[(s(1100, 1, 1100, 200), true)][..]));
        // without what is known
        let mut rest = Vec::new();
        without(&[(5, 10), (1020, 1030), (1090, 1200)], 1000, s(7, 1, 10, 90), &mut |s| rest.push(s));
        assert_eq!(rest, [s(7, 1, 10, 10), s(27, 1, 30, 60)]);
    }

    #[test]
    fn what_both_have() {
        for (a, b, behind, before) in [("", "", 0, 0), ("abc", "abd", 2, 0), ("xabc", "abc", 0, 3), ("a", "a", 1, 1)] {
            assert_eq!(same_behind(a.as_bytes(), b.as_bytes()), behind);
            assert_eq!(same_before(a.as_bytes(), b.as_bytes()), before);
        }
        let long: Vec<u8> = (0..100).collect();
        for i in 0..100 {
            let mut other = long.clone();
            other[i] ^= 1;
            assert_eq!((same_behind(&long, &other), same_before(&long, &other)), (i, 99 - i));
        }
    }
}
