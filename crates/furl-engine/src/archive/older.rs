//! What an archive that keeps versions has already, for whoever adds another one.
//!
//! Within a job `Earlier` knows pieces of about a kilobyte of everything that groups have had so far. For all that an archive may have
//! gathered in years that would be far too many, so it only keeps fingerprints of larger pieces, and only of files that have such. They
//! find what is unchanged in large files, and what has moved. What has changed in between, and all small files, are compared with their
//! older selves: these are read from the archive and cut into small pieces, and then everything goes on as if they had just gone by.
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::collections::{HashMap, HashSet};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use super::container::Container;
use super::contents::{Request, Target};
use super::crypto::random;
use super::decode::{Ranges, blocks_for};
use super::earlier::{Knife, Known, Piece, cut_by};
use super::group::{FilePart, Job, RawBytes};
use super::index::{Group, Item, MOST_RAW, Repeat, any_between, group_at};
use super::io::is_about_refused;
use super::ledger::Sheet;
use super::progress::{Status, TimeTaken};
use super::read::{Kept, decode_items, restore};
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::{HASH_LEAF, fold_multiply};
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::memory;
use crate::base::pool::{Pool, Priority, attempt, lock, wait};
use crate::base::sha256::sha256;
use crate::base::{Apart, Fault, Res, trace};
use crate::{Phase, StopToken, Times};

/// Of the pieces that an archive remembers, on average.
const AVERAGE: usize = 64 << 10;
/// Smaller files have none. They are found by their size and checksum, and compared.
const LEAST: u64 = AVERAGE as u64;
/// Large files are cut at multiples of this as well, so that many threads can do it.
pub const STEP: u64 = 4 << 20;
/// No piece is larger. What goes on for so long without a place to cut is cut there.
const LARGEST: usize = 16 * AVERAGE;
/// So many parts can a piece have that lie in different groups. Each of them is a copy of its own when the piece is found again. Among a thousand that have some, two have more than 256 of them.
pub const MOST_PARTS: usize = 512;

/// So much is read for every version to find out whether it will come out again: first what it takes from older ones and nobody has read for it yet, as it is stored, and then its new files (`versions.rs`). For whole drives
/// all of it would take too long. Tests make it small.
pub static READ_AT_MOST: AtomicU64 = AtomicU64::new(2 << 30);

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
    /// Where it lies among all that groups have.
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
        p.size = r.number_up_to(LARGEST as u64) as u32;
        p.at += last;
        last = p.end();
    }
    new.iter_mut().for_each(|p| p.digest = core::array::from_fn(|_| r.fixed64()));
    let good = new.first().is_none_or(|p| p.at >= after) && last <= MOST_RAW && r.ok() && r.at_end();
    good.then_some(())
}

/// Fingerprints that stand on the sheets of one shelf, in the order of their places.
#[derive(Default)]
pub struct Shelf {
    pub all: Vec<Print>,
    /// How many of them stand on each sheet that can be read.
    pub counts: Vec<usize>,
    /// The numbers of the others. Nobody needs what stands there: without it, something may only be stored a second time. So they go when the list is written again.
    lost: Vec<usize>,
}
impl Shelf {
    /// `is_right`: whether somebody can copy a piece from there.
    fn load(c: &Container, sheets: &[Sheet], is_right: impl Fn(&Print) -> bool) -> Res<Self> {
        let mut x = Self::default();
        for (i, sheet) in sheets.iter().enumerate() {
            let before = x.all.len();
            let mut load = || {
                let data = c.read_sheet(sheet)?;
                let after = x.all.last().map_or(0, Print::end);
                read_prints(&data, after, &mut x.all).ok_or(Fault::Damaged)?;
                if x.all[before..].iter().all(&is_right) { Ok(()) } else { Err(Fault::Damaged) }
            };
            match load() {
                Err(fault) if fault.is_damage() => {
                    x.all.truncate(before);
                    x.lost.add(i);
                }
                done => {
                    done?;
                    x.counts.add(x.all.len() - before);
                }
            }
        }
        Ok(x)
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
}
/// All fingerprints of an archive, and a table to find them.
#[derive(Default)]
pub struct Prints {
    /// Of pieces that are their group's own from the first byte to the last.
    pub own: Shelf,
    /// Of pieces that have copies from other groups in them.
    pub scattered: Shelf,
    /// Numbers plus 1, those of the scattered ones behind the others; 0 is free. Nobody who makes an archive knows in which order it is filled.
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
        let groups = &c.index.groups;
        let is_own = |p: &Print| {
            let g = group_at(groups, p.at);
            let mut whole = false;
            each_part(groups, p.at, p.size.into(), &mut |s| whole = Some(s.group) == g && s.size == p.size.into());
            whole
        };
        x.own = Shelf::load(c, &book.ledger.prints, is_own)?;
        x.scattered = Shelf::load(c, &book.ledger.scattered, |p| parts_of(groups, p).is_some())?;
        let mut key = [0; 16];
        random(&mut key)?;
        x.key = key.as_chunks().0.iter().map(|k| u64::from_le_bytes(*k)).collect::<Vec<_>>().try_into().unwrap();
        let count = x.own.all.len() + x.scattered.all.len();
        x.table = heap::zeros((2 * count).next_power_of_two());
        for i in 0..count {
            // the last one counts, so that a wrong one does not hide the right one that has come later
            let slot = x.slot_of(&x.number(i).digest);
            if x.table[slot].checked_sub(1).is_none_or(|there| x.number(there as usize).at < x.number(i).at) {
                x.table[slot] = i as u32 + 1;
            }
        }
        x.unsure = heap::gather(groups.iter().filter_map(Group::unsure));
        Ok(x)
    }
    fn number(&self, i: usize) -> &Print {
        self.own.all.get(i).unwrap_or_else(|| &self.scattered.all[i - self.own.all.len()])
    }
    /// The place in the table of the one with this digest, or where it would be.
    fn slot_of(&self, digest: &Digest) -> usize {
        let mask = self.table.len() - 1;
        let mut slot = fold_multiply(digest[0] ^ self.key[0], digest[1] ^ self.key[1]) as usize & mask;
        while let Some(i) = self.table[slot].checked_sub(1)
            && self.number(i as usize).digest != *digest
        {
            slot = (slot + 1) & mask;
        }
        slot
    }
    fn find(&self, digest: &Digest, size: u32) -> Option<&Print> {
        if self.table.is_empty() {
            return None;
        }
        let found = self.table[self.slot_of(digest)].checked_sub(1).map(|i| self.number(i as usize));
        found.filter(|p| p.size == size)
    }
    /// How many bytes of a file nobody would have to look for in the archive. For tests.
    pub fn known_of(&self, file: &[u8]) -> usize {
        let mut known = 0;
        for bytes in file.chunks(STEP as usize) {
            each_large_piece(bytes, |from, to| {
                let bytes = &bytes[from..to];
                let is_known = is_plain(bytes) || self.find(&digest(bytes), bytes.len() as u32).is_some();
                known += if is_known { bytes.len() } else { 0 };
            });
        }
        known
    }
}

/// A file, or the part of it that lies in the group, and what is known about it before it is looked at.
pub struct NewPart {
    pub at: FilePart,
    /// Stretches of it that nobody has read, see `Older::unread`. There is nothing but zeros in memory.
    pub unread: Vec<Repeat>,
    /// Large pieces end at every multiple of this in the file, if nowhere else. For a file of which only some megabytes are read, each of them has to have pieces of its own: one that begins in front of it would not be found.
    pub step: u64,
    /// Its older self in the stream, if there was one: beginning and size.
    pub older: Option<(u64, u64)>,
    /// Where its counterpart is in there, if somebody knows exactly: beginnings and ends, sorted. Otherwise it is looked for around the same place.
    pub places: Option<Vec<(u64, u64)>>,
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
/// A stretch of the group whose content lies elsewhere already.
struct Run {
    at: u64,
    size: u64,
    /// Among all that groups have. Copies from other groups can be in there. None if it is the same byte all the way, like zeros: that takes next to no room as it is, so nobody has to look for it anywhere.
    place: Option<u64>,
}
/// A piece of a file, and what is known of it: where it lies in the group, its size, and that.
type Found<'a> = (u64, u32, Seen<'a>);
/// What is known of a piece that somebody has just looked at.
#[derive(Clone, Copy)]
enum Seen<'a> {
    New(Digest),
    There(&'a Print),
    /// The same byte all the way.
    Plain,
}
/// A stretch of an older file, and which group has it as its own.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Segment {
    /// In the file.
    pub at: u64,
    pub size: u64,
    pub group: usize,
    /// In that group.
    pub from: u64,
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

/// What is known of the blocks of older groups, by group and number.
#[derive(Default)]
struct Checks {
    /// Whether each of them is as it was written.
    known: HashMap<(usize, usize), bool>,
    /// Groups of which some are not.
    bad: HashSet<usize>,
    /// Bytes that were read only for that.
    read: u64,
    is_full: bool,
    /// What `Ahead` is going to look at. Whoever needs to know waits for it.
    pending: HashSet<(usize, usize)>,
}
impl Checks {
    /// Whether one more may be read for that. It counts as read then. After the first one that is too much nothing more is.
    fn has_time_for(&mut self, group: &Group, block: usize) -> bool {
        let read = self.read + u64::from(group.blocks[block].size);
        self.is_full |= read > READ_AT_MOST.load(Ordering::Relaxed);
        if !self.is_full {
            self.read = read;
        }
        !self.is_full
    }
    fn learn(&mut self, g: usize, b: usize, is_good: bool) {
        self.known.make_room();
        self.known.insert((g, b), is_good);
        if !is_good {
            self.bad.make_room();
            self.bad.insert(g);
        }
    }
}

/// Blocks that somebody is going to look at while others work on the groups that need them (`Older::ahead`). As soon as this is gone nobody waits for them any more, whether anybody has looked at them, or has never begun because there was
/// no memory for his thread.
pub struct Ahead<'a, 'c> {
    older: &'a Older<'c>,
    blocks: Vec<(usize, usize)>,
}
impl Drop for Ahead<'_, '_> {
    fn drop(&mut self) {
        self.older.nobody_checks();
    }
}

impl Ahead<'_, '_> {
    /// The blocks that `unread` is going to ask for first, as many as there is time for. `leaves`: how many megabytes the file has; the rest as in `unread`. From here on others wait for them.
    pub fn plan(&mut self, file: (u64, u64), leaves: u64, ask: impl Fn(u64) -> Option<u64>) {
        /// Megabytes: blocks have no more than a few.
        const STEP: usize = 64;
        let older = self.older;
        let (groups, checks) = (older.groups(), &mut *lock(&older.checks));
        for first in (0..leaves).step_by(STEP) {
            let mut wanted: Vec<(usize, Ranges)> = Vec::new();
            for n in first..(first + STEP as u64).min(leaves) {
                let own = ask(n).and_then(|old| older.segments_of(file, old));
                own.iter().flatten().for_each(|s| note(&mut wanted, s.group, s.from, s.size));
            }
            for (g, which) in wanted {
                for x in blocks_for(&groups[g], which).into_iter().map(|b| (g, b)) {
                    if checks.pending.contains(&x) || checks.known.contains_key(&x) {
                        continue;
                    }
                    if !checks.has_time_for(&groups[g], x.1) {
                        return;
                    }
                    checks.pending.make_room();
                    checks.pending.insert(x);
                    self.blocks.add(x);
                }
            }
        }
    }
    /// Looks at them.
    pub fn check(&self, threads: usize, stop: &StopToken) -> Res {
        /// They hardly do anything but wait for the disk.
        const MOST: usize = 4;
        let (older, begin) = (self.older, Instant::now());
        let pool = Pool::new(threads.clamp(1, MOST) as u32)?;
        pool.each(self.blocks.len(), Priority::Normal, |i| {
            if older.is_over.load(Ordering::Relaxed) {
                return Err(Fault::Cancelled);
            }
            let (g, b) = self.blocks[i];
            let is_good = older.look_at(g, b, stop)?;
            let mut checks = lock(&older.checks);
            checks.learn(g, b, is_good);
            checks.pending.remove(&(g, b));
            older.news.notify_all();
            Ok(())
        })?;
        older.check_time.add(begin);
        Ok(())
    }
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
    checks: Mutex<Checks>,
    /// There is less in `Checks::pending`.
    news: Condvar,
    /// Nobody needs to know any more.
    is_over: AtomicBool,
    /// How long it took to look at blocks, to unpack some, and all that `compare` does.
    check_time: TimeTaken,
    unpack_time: TimeTaken,
    compare_time: TimeTaken,
    /// Somebody has come upon a damaged place.
    is_damaged: AtomicBool,
}
impl<'a> Older<'a> {
    pub fn new(c: Option<&'a Container>) -> Self {
        Self {
            c,
            prints: OnceLock::new(),
            same: HashMap::new(),
            taken: Mutex::default(),
            reserved: HashSet::new(),
            checks: Mutex::default(),
            news: Condvar::new(),
            is_over: AtomicBool::new(false),
            check_time: TimeTaken::default(),
            unpack_time: TimeTaken::default(),
            compare_time: TimeTaken::default(),
            is_damaged: AtomicBool::new(false),
        }
    }
    pub fn reserve(&mut self, start: u64) {
        self.reserved.make_room();
        self.reserved.insert(start);
    }
    pub fn reserved(&self, start: u64) -> bool {
        self.reserved.contains(&start)
    }
    /// Whether something in the archive was damaged that a new file could have taken from there. Its contents are stored once more then.
    pub fn is_damaged(&self) -> bool {
        self.is_damaged.load(Ordering::Relaxed)
    }
    /// How much was read only to find that out.
    pub fn checked(&self) -> u64 {
        lock(&self.checks).read
    }
    /// What is known here of the times.
    pub fn times(&self) -> Times {
        let (check, unpack) = (self.check_time.seconds(), self.unpack_time.seconds());
        Times { check, unpack, compare: (self.compare_time.seconds() - unpack).max(0.0), ..Default::default() }
    }
    /// Whether the new version takes more from older ones than somebody has looked at.
    pub fn is_unchecked(&self) -> bool {
        lock(&self.checks).is_full
    }
    fn note_damage(&self, e: &Fault) {
        if e.is_damage() || matches!(e, Fault::Error(e) if is_about_refused(e)) {
            self.is_damaged.store(true, Ordering::Relaxed);
        }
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

    /// What does not have to be read of a part of a file, because it is as in the version before (`MadeUp::as_before`): copies from older groups, sorted, every megabyte covered from its first byte
    /// to its last. `older`: that file in the stream. `ask`: the number of the same megabyte there. What is damaged, not there, or torn to shreds is left out, so that it is read.
    pub fn unread(
        &self, at: &FilePart, held: u64, older: (u64, u64), ask: impl Fn(u64) -> Option<u64>, hands: Hands,
    ) -> Res<Vec<Repeat>> {
        let _span = trace::span("(unread)");
        let (groups, leaf) = (self.groups(), HASH_LEAF as u64);
        let mut all: Vec<(u64, Vec<Segment>)> = Vec::new();
        for n in at.file_offset.div_ceil(leaf)..(at.file_offset + at.size) / leaf {
            if let Some(own) = ask(n).and_then(|old| self.segments_of(older, old)) {
                all.add((at.offset + n * leaf - at.file_offset, own));
            }
        }
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        all.iter().flat_map(|x| &x.1).for_each(|s| note(&mut wanted, s.group, s.from, s.size));
        let checks = &*self.check(wanted, hands)?;
        let mut out: Vec<Repeat> = Vec::new();
        for (to, own) in all.iter().filter(|x| x.1.iter().all(|s| self.is_good(s, checks))) {
            let mut to = *to;
            for s in own {
                let from = (groups[s.group].held + s.from) as i64 - held as i64;
                match out.last_mut() {
                    // a source lies in one group
                    Some(c) if s.from != 0 && c.end() == to && c.from + c.size as i64 == from => c.size += s.size,
                    _ => out.add(Repeat { to, from, size: s.size }),
                }
                to += s.size;
            }
        }
        Ok(out)
    }
    /// Where older groups have a whole megabyte of a file in the stream. None if something of it is not there, or if it is torn to shreds.
    fn segments_of(&self, file: (u64, u64), number: u64) -> Option<Vec<Segment>> {
        /// Of so many copies a megabyte may consist. With more of them it is read, because each takes its place in the index.
        const MOST: usize = 64;
        let leaf = HASH_LEAF as u64;
        let from = number.checked_mul(leaf)?;
        let end = from.checked_add(leaf).filter(|end| *end <= file.1)?;
        let (mut own, mut next, mut is_whole) = (Vec::new(), from, true);
        self.each_segment(file.0, from, end, &mut |s, is_content| {
            // holes leave gaps, and what is made again has no place of its own
            is_whole &= !is_content && s.at == next && own.len() < MOST;
            next = s.at + s.size;
            own.add(s);
        });
        (is_whole && next == end).then_some(own)
    }
    /// For blocks that somebody looks at before they are asked for.
    pub fn ahead(&self) -> Ahead<'_, 'a> {
        Ahead { older: self, blocks: Vec::new() }
    }
    /// What is still pending is left to whoever needs it.
    fn nobody_checks(&self) {
        {
            let (groups, checks) = (self.groups(), &mut *lock(&self.checks));
            // Nobody has read them, so there is still time for that. Once all is over it only matters that the count is the same every time.
            if !checks.pending.is_empty() && !self.is_over.load(Ordering::Relaxed) {
                checks.read -= checks.pending.iter().map(|&(g, b)| u64::from(groups[g].blocks[b].size)).sum::<u64>();
                checks.is_full = false;
            }
            checks.pending.clear();
        }
        self.news.notify_all();
    }
    /// `Ahead::check` can end.
    pub fn is_over(&self) {
        self.is_over.store(true, Ordering::Relaxed);
    }
    /// Whether nobody has found damage in the blocks with it.
    fn is_good(&self, s: &Segment, checks: &Checks) -> bool {
        let mut own = Ranges::default();
        own.add(s.from, s.size);
        !checks.bad.contains(&s.group)
            || blocks_for(&self.groups()[s.group], own).iter().all(|&b| checks.known.get(&(s.group, b)) != Some(&false))
    }

    /// Finds files that some version has as a whole, under whatever name: where they begin in the stream. The new version can have them
    /// from there. Size and checksum say which these may be, but only a comparison tells.
    pub fn find_whole(&self, raw: RawBytes, parts: &[NewPart], hands: Hands) -> Res<Vec<Option<u64>>> {
        let mut found = heap::filled(None, parts.len());
        let Some(c) = self.c else { return Ok(found) };
        let mut maybe: Vec<(u64, usize)> = Vec::new();
        {
            let mut taken = lock(&self.taken);
            // what nobody has read cannot be compared, and it is known anyway
            for (i, p) in parts.iter().enumerate().filter(|(_, p)| p.unread.is_empty()) {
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
            Err(e) => {
                self.note_damage(&e);
                false
            }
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
        self.compare_time.of(|| self.compare_all(raw, held, parts, pieces, knife, hands))
    }
    fn compare_all(
        &self, raw: RawBytes, held: u64, parts: &[NewPart], pieces: &[Vec<Piece>], knife: &Knife, hands: Hands,
    ) -> Res<Compared> {
        let (mut found, new) = self.find_large_pieces(raw, parts, hands)?;
        // These are known as well. Otherwise somebody would look for their old selves.
        let unread = parts.iter().flat_map(|p| &p.unread);
        found.add_each(unread.map(|c| Run { at: c.to, size: c.size, place: Some((held as i64 + c.from) as u64) }));
        found.sort_unstable_by_key(|r| r.at);
        let mut out = Compared { new, ..Default::default() };
        let groups = self.groups();
        if groups.is_empty() {
            return Ok(out);
        }
        let runs = self.parts_of_runs(&found, parts);
        // All that the older ones have. If the new ones have it as often, it does not have to be read from the archive: something can be there several times, and only one of them has changed.
        let mut segments: Vec<Vec<(Segment, bool)>> = heap::list(parts.len());
        let same = |p: &NewPart| p.whole.and_then(|w| self.same.get(&w).map(|start| (*start, w.0)));
        for p in parts {
            let mut all = Vec::new();
            if let Some((start, size)) = same(p).or(p.older) {
                // something may have come in or gone in front of it
                const MARGIN: u64 = 1 << 20;
                let around = (p.at.file_offset.saturating_sub(MARGIN), p.at.file_offset + p.at.size + MARGIN);
                for &(from, to) in p.places.as_deref().unwrap_or(&[around]) {
                    self.each_segment(start, from.min(size), to.min(size), &mut |s, is_content| {
                        all.add((s, is_content))
                    });
                }
            }
            segments.push(all);
        }
        let place = |s: &Segment| (groups[s.group].held + s.from, s.size);
        let old = segments.iter().flatten().map(|x| place(&x.0));
        let unknown = more_often(old, runs.iter().filter_map(|r| Some((r.place?, r.size))));
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        let (mut open, mut contents) = (Vec::new(), Vec::new());
        for (p, all) in parts.iter().zip(segments) {
            let mine = &found[found.partition_point(|r| r.at < p.at.offset)..];
            let mine = &mine[..mine.partition_point(|r| r.at < p.at.offset + p.at.size)];
            if mine.iter().map(|r| r.size).sum::<u64>() == p.at.size {
                continue;
            }
            let mut segments = Vec::new();
            let mut add = |s: Segment, is_content: bool| {
                note(&mut wanted, s.group, s.from, s.size);
                if is_content { &mut contents } else { &mut segments }.add(s);
            };
            for (s, is_content) in all {
                within(&unknown, place(&s).0, s, &mut |s| add(s, is_content));
            }
            if p.places.is_none() {
                each_neighbour(groups, &p.at, mine, &mut |s| add(s, false));
            }
            segments.sort_unstable_by_key(|s| s.at);
            let size = same(p).or(p.older).map_or(0, |x| x.1);
            if !segments.is_empty() {
                open.add(OldFile { new: p, size, runs: mine, segments });
            }
        }
        // Where there is damage nobody should copy from. The new files are stored as a whole, as if they were the first ones.
        let old = self.restore(wanted, hands)?;
        let pieces: Vec<&Piece> = heap::gather(pieces.iter().flatten());
        let mut found: Vec<Vec<Run>> = heap::gather(open.iter().map(|_| Vec::new()));
        hands.pool.each_of(&mut found, hands.priority, |i, found| {
            let _span = trace::span("compare");
            *found = open[i].compare(raw, &pieces, knife, &old);
            Ok(())
        })?;
        let mut all: Vec<Run> = heap::gather(runs.into_iter().filter(|r| r.place.is_some()));
        all.add_each(found.into_iter().flatten());
        all.sort_unstable_by_key(|r| r.at);
        // what goes on beside a known piece is one copy with it
        let mut copies = heap::list(all.len());
        all.into_iter().for_each(|r| self.add_run(&mut copies, parts, r));
        let from = |r: &Run| r.place.unwrap() as i64 - held as i64;
        out.copies = heap::gather(copies.iter().map(|r| Repeat { to: r.at, from: from(r), size: r.size }));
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
        let parts: Vec<NewPart> = heap::gather(streams.iter().map(|at| NewPart {
            at: *at,
            unread: Vec::new(),
            step: STEP,
            older: None,
            places: None,
            whole: None,
            ends: true,
        }));
        let (found, new) = self.find_large_pieces(contents, &parts, hands)?;
        let mut out = Compared { new, ..Default::default() };
        let runs = self.parts_of_runs(&found, &parts);
        let mut next = runs.iter().peekable();
        for p in pieces.iter().flatten() {
            while next.next_if(|r| r.at + r.size <= p.at()).is_some() {}
            if let Some(r) = next.peek().filter(|r| r.at <= p.at() && p.end() <= r.at + r.size)
                && let Some(place) = r.place
            {
                out.known.add(Known::as_in(p, place + (p.at() - r.at)));
            }
        }
        Ok(out)
    }

    fn find_large_pieces(&self, raw: RawBytes, parts: &[NewPart], hands: Hands) -> Res<(Vec<Run>, Vec<NewPrint>)> {
        let mut slices: Vec<(u64, u64)> = Vec::new();
        for p in parts.iter().filter(|p| p.at.size >= LEAST) {
            for (mut at, end) in beside(&p.unread, p.at.offset, p.at.offset + p.at.size) {
                while at < end {
                    let n = (p.step - (p.at.file_offset + at - p.at.offset) % p.step).min(end - at);
                    slices.add((at, n));
                    at += n;
                }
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
            each_large_piece(bytes, |from, to| {
                let (bytes, size) = (&bytes[from..to], (to - from) as u32);
                let seen = if is_plain(bytes) {
                    Seen::Plain
                } else {
                    let digest = digest(bytes);
                    prints.find(&digest, size).map_or(Seen::New(digest), Seen::There)
                };
                found.add((begin + from as u64, size, seen));
            });
            Ok(())
        })?;
        self.leave_out_damaged(&mut found, hands)?;
        self.leave_out_wrong(&mut found, raw, hands)?;
        let (mut runs, mut new) = (Vec::new(), Vec::new());
        for (at, size, seen) in found.into_iter().flatten() {
            match seen {
                Seen::New(digest) => new.add(NewPrint { digest, at, size }),
                Seen::There(p) => self.add_run(&mut runs, parts, Run { at, size: size.into(), place: Some(p.at) }),
                Seen::Plain => self.add_run(&mut runs, parts, Run { at, size: size.into(), place: None }),
            }
        }
        Ok((runs, new))
    }
    /// A fingerprint says what was stored somewhere, and not that it is still there. So nobody relies on a damaged place, and the contents are stored once more. Blocks are only looked at, and not unpacked, as far as `READ_AT_MOST` allows.
    fn leave_out_damaged(&self, found: &mut [Vec<Found>], hands: Hands) -> Res {
        let groups = self.groups();
        let look = |p: &Print, f: &mut dyn FnMut(Segment)| each_part(groups, p.at, p.size.into(), &mut |s| f(s));
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        for (_, _, seen) in found.iter().flatten() {
            if let Seen::There(p) = seen {
                look(p, &mut |s| note(&mut wanted, s.group, s.from, s.size));
            }
        }
        let checks = &*self.check(wanted, hands)?;
        if checks.bad.is_empty() {
            return Ok(());
        }
        for (_, _, seen) in found.iter_mut().flatten() {
            let Seen::There(p) = *seen else { continue };
            let mut is_good = true;
            look(p, &mut |s| {
                is_good = is_good && self.is_good(&s, checks);
            });
            if !is_good {
                *seen = Seen::New(p.digest);
            }
        }
        Ok(())
    }
    /// Looks at the blocks with these parts of groups, if nobody has done that yet and as long as there is time for more. Groups are read one after the other, so it is the same blocks every time.
    fn check(&self, wanted: Vec<(usize, Ranges)>, hands: Hands) -> Res<MutexGuard<'_, Checks>> {
        let (groups, mut checks) = (self.groups(), lock(&self.checks));
        if checks.is_full && checks.pending.is_empty() {
            return Ok(checks);
        }
        let mut blocks: Vec<(usize, usize)> = Vec::new();
        for (g, which) in wanted {
            blocks.add_each(blocks_for(&groups[g], which).into_iter().map(|b| (g, b)));
        }
        while blocks.iter().any(|x| checks.pending.contains(x)) {
            checks = wait(&self.news, checks);
        }
        blocks.retain(|x| !checks.known.contains_key(x));
        let many = blocks.iter().take_while(|(g, b)| checks.has_time_for(&groups[*g], *b)).count();
        if many == 0 {
            return Ok(checks);
        }
        drop(checks);
        let begin = Instant::now();
        let mut open: Vec<bool> = heap::filled(false, many);
        hands.pool.each_of(&mut open, hands.priority, |i, is_good| {
            *is_good = self.look_at(blocks[i].0, blocks[i].1, hands.stop)?;
            Ok(())
        })?;
        let mut checks = lock(&self.checks);
        self.check_time.add(begin);
        blocks.iter().zip(open).for_each(|((g, b), is_good)| checks.learn(*g, *b, is_good));
        Ok(checks)
    }
    /// Whether a block is as it was written.
    fn look_at(&self, g: usize, b: usize, stop: &StopToken) -> Res<bool> {
        let _span = trace::span("check older blocks");
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        match self.c.unwrap().is_good(&self.groups()[g], b, None) {
            Ok(true) => Ok(true),
            Ok(false) => {
                self.note_damage(&Fault::Damaged);
                Ok(false)
            }
            Err(e @ (Fault::Cancelled | Fault::NoMemory)) => Err(e),
            Err(e) => {
                self.note_damage(&e);
                Ok(false)
            }
        }
    }
    fn restore(&self, wanted: Vec<(usize, Ranges)>, hands: Hands) -> Res<Restored<'a>> {
        self.unpack_time.of(|| Restored::new(self.c.unwrap(), wanted, hands, &|e| self.note_damage(e)))
    }
    /// Up to Furl 1.7.1 a fingerprint could stay although the place that it tells of had got other contents, see `Group::unsure`. Nothing about it says so. So where that is possible for some part of a piece, what the archive has there is compared before anybody relies on it.
    fn leave_out_wrong(&self, found: &mut [Vec<Found>], raw: RawBytes, hands: Hands) -> Res {
        let (groups, unsure) = (self.groups(), &self.prints()?.unsure);
        if unsure.is_empty() {
            return Ok(());
        }
        // the parts in question of a piece that begins at `at`
        let look = |at: u64, p: &Print, f: &mut dyn FnMut(Segment)| {
            each_part(groups, p.at, p.size.into(), &mut |s| {
                let place = groups[s.group].held + s.from;
                if any_between(unsure, place, place + s.size) {
                    f(Segment { at: at + s.at, ..s });
                }
            });
        };
        let mut wanted: Vec<(usize, Ranges)> = Vec::new();
        for (at, _, seen) in found.iter().flatten() {
            if let Seen::There(p) = seen {
                look(*at, p, &mut |s| note(&mut wanted, s.group, s.from, s.size));
            }
        }
        if wanted.is_empty() {
            return Ok(());
        }
        let there = self.restore(wanted, hands)?;
        for (at, _, seen) in found.iter_mut().flatten() {
            let Seen::There(p) = *seen else { continue };
            let mut is_right = true;
            look(*at, p, &mut |s| {
                is_right &= there.bytes(&s) == Some(unsafe { raw.part(s.at as usize, s.size as usize) });
            });
            if !is_right {
                *seen = Seen::New(p.digest);
            }
        }
        Ok(())
    }
    /// Another one, or the last one gets longer, if both lie side by side in one group and belong to one file.
    fn add_run(&self, runs: &mut Vec<Run>, parts: &[NewPart], new: Run) {
        let starts = |place: u64| self.groups().binary_search_by_key(&place, |g| g.held).is_ok();
        let is_file = |at: u64| parts.binary_search_by_key(&at, |p| p.at.offset).is_ok();
        match runs.last_mut() {
            Some(r)
                if r.at + r.size == new.at
                    && r.place.map(|x| x + r.size) == new.place
                    && !new.place.is_some_and(starts)
                    && !is_file(new.at) =>
            {
                r.size += new.size;
            }
            _ => runs.add(new),
        }
    }
    /// The same runs, but in parts, each where a group has it as its own: whoever copies from there must not copy from a copy.
    fn parts_of_runs(&self, found: &[Run], parts: &[NewPart]) -> Vec<Run> {
        let (groups, mut runs) = (self.groups(), heap::list(found.len()));
        for r in found {
            let Some(place) = r.place else {
                self.add_run(&mut runs, parts, Run { ..*r });
                continue;
            };
            each_part(groups, place, r.size, &mut |s| {
                let place = Some(groups[s.group].held + s.from);
                self.add_run(&mut runs, parts, Run { at: r.at + s.at, size: s.size, place });
            });
        }
        runs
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

/// What lies between two places and in none of these copies, which are sorted: beginnings and ends.
pub fn beside(copies: &[Repeat], from: u64, to: u64) -> Vec<(u64, u64)> {
    let (mut all, mut at) = (Vec::new(), from);
    for c in copies[copies.partition_point(|c| c.end() <= from)..].iter().take_while(|c| c.to < to) {
        if at < c.to {
            all.add((at, c.to));
        }
        at = at.max(c.end());
    }
    if at < to {
        all.add((at, to));
    }
    all
}
/// The same byte all the way.
fn is_plain(bytes: &[u8]) -> bool {
    bytes[1..] == bytes[..bytes.len() - 1]
}
/// Cuts a stretch of a file into large pieces, and leaves nothing out: f(from, to). What repeats itself for longer than a piece may be has no place to cut, and `cut_by` says
/// nothing about it. That is cut from its beginning on.
fn each_large_piece(bytes: &[u8], mut f: impl FnMut(usize, usize)) {
    let mut pieces: Vec<(usize, usize)> = Vec::new();
    cut_by(AVERAGE, bytes, |from, to| pieces.add((from, to)));
    let mut at = 0;
    for (from, to) in pieces.into_iter().chain([(bytes.len(), bytes.len())]) {
        while at < from {
            let end = (at + LARGEST).min(from);
            f(at, end);
            at = end;
        }
        if from < to {
            f(from, to);
        }
        at = to;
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
/// at least for a while. What the file has anyway is left out. `at` is no place in an older file then, but far behind the end of all.
fn each_neighbour(groups: &[Group], file: &FilePart, runs: &[Run], f: &mut impl FnMut(Segment)) {
    const MOST: u64 = 1 << 20;
    let (mut beside, mut known) = (Ranges::default(), Ranges::default());
    let mut last = Run { at: file.offset, size: 0, place: None };
    let end = Run { at: file.offset + file.size, size: 0, place: None };
    for r in runs.iter().chain([&end]) {
        let gap = (r.at - last.at - last.size).min(MOST);
        if let Some(place) = last.place.filter(|_| gap != 0)
            && let Some(g) = group_at(groups, place)
        {
            let from = place + last.size;
            // what follows files and contents are only notes about packers
            let to = (from + gap).min(groups[g].held + groups[g].notes_begin());
            beside.add(from, to.saturating_sub(from));
        }
        if let Some(place) = r.place
            && let Some(g) = group_at(groups, place)
        {
            let from = place.saturating_sub(gap).max(groups[g].held);
            beside.add(from, place - from);
            known.add(place, r.size);
        }
        last = Run { ..*r };
    }
    let mut at = 1 << 61;
    let mut part = |mut from: u64, to: u64| {
        while from < to
            && let Some(g) = group_at(groups, from)
        {
            let (held, end) = (groups[g].held, to.min(groups[g].held_end()));
            each_own(groups, g, from - held, end - held, &mut |s| f(Segment { at: at + (held + s.at - from), ..s }));
            at += end - from;
            from = end;
        }
        at += 1; // apart from the next one
    };
    for s in beside.iter() {
        let (mut from, to) = (s.offset, s.offset + s.size);
        known.each(from, s.size, |at, n| {
            part(from, at);
            from = at + n;
        });
        part(from, to);
    }
}
/// Calls f for the parts of what lies between two places among all that groups have, with the groups that have them as their own. `at` counts from the first one.
fn each_part(groups: &[Group], place: u64, size: u64, f: &mut impl FnMut(Segment)) {
    let Some(g) = group_at(groups, place).filter(|g| place + size <= groups[*g].held_end()) else { return };
    let from = place - groups[g].held;
    each_own(groups, g, from, from + size, &mut |s| f(Segment { at: s.at - from, ..s }));
}
/// All parts of a piece, as groups and places in these with their sizes. None if something of it is nowhere, or if there are too many.
pub fn parts_of(groups: &[Group], p: &Print) -> Option<Vec<(usize, u64, u64)>> {
    let (mut all, mut size, mut count) = (Vec::<(usize, u64, u64)>::new(), 0, 0);
    each_part(groups, p.at, p.size.into(), &mut |s| {
        (size, count) = (size + s.size, count + 1);
        match all.last_mut() {
            // two copies side by side, of what lies side by side as well
            Some((group, from, size)) if *group == s.group && *from + *size == s.from => *size += s.size,
            _ if count <= MOST_PARTS => all.add((s.group, s.from, s.size)),
            _ => {}
        }
    });
    (size == u64::from(p.size) && count <= MOST_PARTS).then_some(all)
}
/// The stretches that there are more of in `old` than in `new`, sorted: beginnings and ends. Both are places and sizes, in any order.
fn more_often(old: impl Iterator<Item = (u64, u64)>, new: impl Iterator<Item = (u64, u64)>) -> Vec<(u64, u64)> {
    let mut steps: Vec<(u64, i64)> = Vec::new();
    let all = old.map(|x| (x, 1)).chain(new.map(|x| (x, -1)));
    all.for_each(|((at, size), n)| steps.add_each([(at, n), (at + size, -n)]));
    steps.sort_unstable();
    let (mut out, mut from, mut more) = (Vec::new(), 0, 0);
    for same in steps.chunk_by(|a, b| a.0 == b.0) {
        let (at, now) = (same[0].0, more + same.iter().map(|x| x.1).sum::<i64>());
        if more <= 0 && now > 0 {
            from = at;
        } else if more > 0 && now <= 0 {
            out.add((from, at));
        }
        more = now;
    }
    out
}
/// The parts of a segment that lie in one of these stretches, which are sorted: beginnings and ends. `place`: where it begins itself.
fn within(all: &[(u64, u64)], place: u64, s: Segment, f: &mut impl FnMut(Segment)) {
    let end = place + s.size;
    for &(a, b) in all[all.partition_point(|x| x.1 <= place)..].iter().take_while(|x| x.0 < end) {
        let (a, b) = (a.max(place), b.min(end));
        f(Segment { at: s.at + (a - place), size: b - a, from: s.from + (a - place), ..s });
    }
}
/// Calls f for everything between two places in a group that is its own, and for what lies there as a copy from another group, where that
/// one has it. `at` is the place in this group. Holes are left out.
pub fn each_own(groups: &[Group], g: usize, from: u64, to: u64, f: &mut impl FnMut(Segment)) {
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
    /// `fails`: hears why something is not there. Parts of a group often have to wait for each other, so several groups come at once, as far as there is memory for that.
    fn new(c: &'a Container, wanted: Vec<(usize, Ranges)>, hands: Hands, fails: &(dyn Fn(&Fault) + Sync)) -> Res<Self> {
        const MOST: u64 = 8;
        let groups = &c.index.groups[..];
        let mut kept: Vec<Option<Kept>> = heap::gather(wanted.iter().map(|_| None));
        // the group itself, and what it was made of
        let largest = 2 * wanted.iter().map(|(g, _)| groups[*g].whole()).max().unwrap_or(0);
        let room = (memory::available() / 4).checked_div(largest).unwrap_or(1).clamp(1, MOST) as usize;
        let each = Apart::new(&mut kept);
        let (next, late) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
        let one = |i: usize| -> Res {
            let (g, which) = &wanted[i];
            let not_counted = AtomicU64::new(0);
            let job = Job { pool: hands.pool, stop: hands.stop, bytes_done: &not_counted };
            let r = attempt(|| restore(c, &groups[*g], which, job, false));
            // every one of them comes once at a time
            *unsafe { each.at(i) } = match r {
                Ok(x) => Some(x),
                Err(e @ (Fault::Cancelled | Fault::NoMemory)) => return Err(e),
                Err(e) => {
                    fails(&e);
                    None
                }
            };
            Ok(())
        };
        hands.pool.each(room.min(hands.pool.size()).min(wanted.len()), hands.priority, |_| {
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= wanted.len() {
                    return Ok(());
                }
                match one(i) {
                    Err(Fault::NoMemory) => lock(&late).add(i),
                    r => r?,
                }
            }
        })?;
        // perhaps there is enough for one at a time
        late.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().try_for_each(one)?;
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
    fn compare(&self, raw: RawBytes, pieces: &[&Piece], knife: &Knife, old: &Restored) -> Vec<Run> {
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
                if b - a >= SHORTEST {
                    copies.add(Run { at: new.offset + to + (a - from), size: b - a, place: Some(place) });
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
    }

    /// What the older files have more often than the new ones has to be looked at, and nothing else.
    #[test]
    fn what_is_not_known() {
        let more = |old: &[(u64, u64)], new: &[(u64, u64)]| more_often(old.iter().copied(), new.iter().copied());
        assert_eq!(more(&[], &[(5, 10)]), []);
        assert_eq!(more(&[(5, 10)], &[]), [(5, 15)]);
        assert_eq!(more(&[(5, 10), (15, 5)], &[(8, 4)]), [(5, 8), (12, 20)]);
        // twice, and one of them is known
        assert_eq!(more(&[(0, 10), (5, 10)], &[(0, 10)]), [(5, 15)]);
        assert_eq!(more(&[(0, 10), (5, 10)], &[(0, 10), (5, 10)]), []);
        assert_eq!(more(&[(0, 10)], &[(0, 10), (0, 10), (20, 5)]), []);
        // the same by counting, byte by byte
        let mut x = 7u64;
        for _ in 0..300 {
            let mut some = || -> Vec<(u64, u64)> {
                let mut next = |n: u64| {
                    x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
                    (x >> 33) % n
                };
                (0..next(6)).map(|_| (next(40), 1 + next(12))).collect()
            };
            let (old, new) = (some(), some());
            let count = |all: &[(u64, u64)], at: u64| all.iter().filter(|x| x.0 <= at && at < x.0 + x.1).count();
            let found = more(&old, &new);
            for at in 0..60 {
                let is_there = found.iter().any(|x| x.0 <= at && at < x.1);
                assert_eq!(is_there, count(&old, at) > count(&new, at), "{at} of {old:?} and {new:?}: {found:?}");
            }
            assert!(found.windows(2).all(|x| x[0].1 < x[1].0), "{found:?}");
        }
        let (mut rest, s) = (Vec::new(), Segment { at: 7, size: 90, group: 1, from: 10 });
        within(&[(5, 10), (1010, 1020), (1030, 1090), (1100, 1200)], 1010, s, &mut |s| rest.push(s));
        assert_eq!(rest, [Segment { size: 10, ..s }, Segment { at: 27, size: 60, from: 30, ..s }]);
    }

    /// What follows a piece that is known, and what comes before it, as far as something of the file is missing there: where the archive has seen it, through copies as well, but nothing that the file has anyway.
    #[test]
    fn what_lies_beside() {
        let far = [Repeat { to: 4000, from: -4000, size: 1000 }].to_vec();
        let group =
            |i: u64, repeats| Group { start: i * 9000, held: i * 9000, raw_size: 9000, repeats, ..Default::default() };
        let groups = [group(0, vec![]), group(1, far)];
        let beside = |size: u64, runs: &[(u64, u64, u64)]| {
            let runs: Vec<Run> = runs.iter().map(|&(at, size, place)| Run { at, size, place: Some(place) }).collect();
            let mut all = Vec::new();
            let file = FilePart { offset: 100, size, file_offset: 0 };
            each_neighbour(&groups, &file, &runs, &mut |s| all.push((s.at - (1 << 61), s.group, s.from, s.size)));
            all
        };
        assert_eq!(beside(500, &[]), []);
        assert_eq!(beside(500, &[(100, 500, 3000)]), []);
        // 50 bytes are missing in the end, or in the beginning, but nobody goes beyond a group
        assert_eq!(beside(500, &[(100, 450, 3000)]), [(0, 0, 3450, 50)]);
        assert_eq!(beside(500, &[(150, 450, 3000)]), [(0, 0, 2950, 50)]);
        assert_eq!(beside(500, &[(150, 450, 9020)]), [(0, 1, 0, 20)]);
        assert_eq!(beside(500, &[(100, 450, 17_540)]), [(0, 1, 8990, 10)]);
        // in between: once, through the copy
        assert_eq!(beside(500, &[(100, 100, 12_900), (300, 300, 13_100)]), [(0, 0, 5000, 100)]);
        assert_eq!(beside(500, &[(100, 100, 12_850), (300, 300, 13_050)]), [(0, 1, 3950, 50), (50, 0, 5000, 50)]);
        // something new came in, and what followed is there behind it
        assert_eq!(beside(500, &[(100, 100, 1000), (300, 300, 1100)]), []);
        assert_eq!(beside(500, &[(100, 100, 1000), (300, 300, 1150)]), [(1, 0, 1100, 50)]);
    }

    /// Nothing of a file is left out, whatever is in it, and what `cut_by` says stays as it is.
    #[test]
    fn large_pieces_of_everything() {
        let mut x = 1u64;
        let mut noise = |n: usize| -> Vec<u8> {
            let mut next = || {
                x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
                (x >> 56) as u8
            };
            (0..n).map(|_| next()).collect()
        };
        let words = |n: usize| b"the same again. ".repeat(n.div_ceil(16))[..n].to_vec();
        let (big, few) = (3 << 20, 100_000);
        for (parts, count) in [
            (vec![], 0),
            (vec![noise(1)], 1),
            (vec![noise(63)], 1),
            (vec![noise(few)], 0),
            (vec![words(big + 5)], 4),
            (vec![vec![0; big], noise(1)], 0),
            (vec![noise(few), words(big), noise(few)], 0),
            (vec![noise(few), words(few), noise(few), vec![7; big], noise(few), words(2 * big + 1)], 0),
        ] {
            let bytes = parts.concat();
            let (mut all, mut told) = (Vec::new(), Vec::new());
            each_large_piece(&bytes, |from, to| all.push((from, to)));
            cut_by(AVERAGE, &bytes, |from, to| told.push((from, to)));
            assert!(all.iter().all(|(from, to)| from < to && to - from <= LARGEST), "{all:?}");
            let ends = [0].into_iter().chain(all.iter().map(|x| x.1));
            assert!(all.iter().map(|x| x.0).chain([bytes.len()]).eq(ends), "{all:?} of {}", bytes.len());
            assert!(told.iter().all(|x| all.contains(x)), "{told:?}, but {all:?}");
            assert!(count == 0 || all.len() == count, "{all:?}");
        }
    }

    /// Where a piece lies apart, every part is found with the group that has it as its own. If something is missing, or if there are too many, it is not known at all.
    #[test]
    fn pieces_that_lie_apart() {
        let group = |i: u64, repeats: Vec<Repeat>| Group {
            start: i * 5000,
            held: i * 5000,
            raw_size: 5000,
            repeats,
            ..Default::default()
        };
        // from the first one, from the second one, within the group, a hole
        let far = [(1000, -9000, 100), (1100, -1000, 50), (2000, 0, 500), (3000, 3000, 10)];
        let far = far.map(|(to, from, size)| Repeat { to, from, size }).to_vec();
        let many = (0..MOST_PARTS as u64).map(|i| Repeat { to: 4 * i, from: i as i64 - 9000, size: 1 }).collect();
        let groups = [group(0, vec![]), group(1, vec![]), group(2, far), group(3, many)];
        let parts = |at: u64, size: u32| parts_of(&groups, &Print { digest: [0; 3], at, size });
        assert_eq!(parts(100, 4000), Some(vec![(0, 100, 4000)]));
        let all = vec![(2, 900, 100), (0, 1000, 100), (1, 4000, 50), (2, 1150, 1000)];
        assert_eq!(parts(10_900, 1250), Some(all));
        assert_eq!(parts(11_050, 60), Some(vec![(0, 1050, 50), (1, 4000, 10)]));
        for (at, size) in [(12_999, 2), (13_005, 1), (4999, 2), (14_990, 11), (20_000, 1), (0, 5001)] {
            assert_eq!(parts(at, size), None, "{size} bytes at {at}");
        }
        // two for each copy, up to the largest number
        assert_eq!(parts(15_000, 2 * MOST_PARTS as u32).unwrap().len(), MOST_PARTS);
        assert_eq!(parts(15_000, 2 * MOST_PARTS as u32 + 1), None);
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
