//! The direct way to pack a group, for the levels where time counts.
//!
//! A short look at samples tells everything that one block has to know of the others. Then every block is a single task,
//! from the file or the group's memory to the finished payload. What a task works on stays in its cache, no thread waits
//! for another one, and the longest tasks come first, so that all threads run out of work at about the same time.
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use super::classify::{Look, Survey, TRIAL};
use super::group::{Owner, PATIENCE, RawBytes, RawGroup, Read};
use super::index::{Codec, Lane, NARROW, Piece, REPEATS, REVERSED, WORDS};
use super::pieces::*;
use super::thorough::{Coder, encode_little_text, encode_scattered, for_large_blocks};
use crate::Level;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::hash::{HASH_LEAF, hash_leaf};
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Stock, outside, stage};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Priority, SomeFree};
use crate::base::{Apart, Buffer, Res, SLACK, trace};
use crate::codec::text::words::Dictionary;
use crate::codec::text::{lzp, wide};
use crate::codec::{bwt, columns, lz, quick, runs, samples};

const M: u64 = 1 << 20;

#[derive(Clone, Copy)]
struct Manner {
    // Bytes of text and of tables that are sorted together. 0: that is left to the quick codec.
    text: u64,
    table: u64,
    /// The same for text that is mostly prose: four times as much makes it 6 % smaller, and source code 1 %. No more, or it takes longer to unpack.
    prose: u64,
    /// Programs get the LZ codec, with the search of the quick one.
    strong: bool,
}
const QUICKEST: Manner = Manner { text: 0, table: 0, prose: 0, strong: false };
/// For the quickest level if files are small: there is time for the better coder.
const SMALL_FILES: Manner = Manner { text: 0, table: 0, prose: 0, strong: true };
const STANDARD: Manner = Manner { text: 2 * M, table: 2 * M, prose: 8 * M, strong: true };
/// Larger sorted blocks than this have steps that threads share: there are fewer of them than threads.
const FOR_ONE: u64 = STANDARD.text;
/// No more of them at a time, as each needs 40 MB to work in. Whoever has no block then helps with one.
const LARGE_AT_ONCE: usize = 12;

/// Symbols coded in one go.
const SORTED_PART: usize = (M * 3 / 4) as usize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Sorted,
    Strong,
    Quick,
    Samples,
    Stored,
}

/// A block to be made of neighbouring pieces.
#[derive(Clone, Copy)]
struct Task {
    way: Way,
    lane: Lane,
    first: usize,
    last: usize,
    size: u64,
    /// So much is probably going to be left of it ...
    left: u64,
    /// ... and so much of it is machine code.
    code: u64,
}
impl Task {
    /// About how many nanoseconds it takes while all threads are busy. What does not shrink takes longer, and so does code, because of the filter. Fitted to the blocks
    /// of seven sets: half of them take between 0.8 and 1.2 times as long.
    fn cost(&self) -> u64 {
        const READ: [u64; 5] = [24, 19, 10, 14, 1];
        const WRITTEN: [u64; 5] = [42, 15, 0, 32, 0];
        const FILTER: u64 = 14;
        let way = self.way as usize;
        self.size * READ[way] + self.left * WRITTEN[way] + self.code * FILTER
    }
    fn is_large(&self) -> bool {
        self.way == Way::Sorted && self.size > FOR_ONE
    }
    /// How many more blocks for one thread that would have been.
    fn more(&self) -> i64 {
        if self.is_large() { self.size.div_ceil(FOR_ONE) as i64 - 1 } else { 0 }
    }
    /// The same, but only one in ten takes longer.
    fn cost_at_most(&self) -> u64 {
        const PERCENT: [u64; 5] = [140, 135, 135, 125, 100];
        self.cost() * PERCENT[self.way as usize] / 100
    }
}

/// Blocks to be made, and the pieces they consist of.
#[derive(Default)]
struct Plan {
    works: Vec<Work>,
    tasks: Vec<Task>,
    /// Of the blocks in the archive.
    places: Vec<usize>,
}
impl Plan {
    /// Puts neighbouring pieces into blocks of at most `most` bytes.
    fn add_blocks(&mut self, way: Way, lane: Lane, first: usize, last: usize, most: u64) {
        let begin = self.tasks.len();
        for i in first..last {
            let w = &self.works[i];
            let size = u64::from(w.piece.size);
            if self.tasks.len() == begin || self.tasks.last().is_some_and(|t| t.size + size > most) {
                self.tasks.add(Task { way, lane, first: i, last: i, size: 0, left: 0, code: 0 });
            }
            let code: u64 = w.regions.iter().map(|r| u64::from(r.size)).sum();
            let t = self.tasks.last_mut().unwrap();
            t.last = i + 1;
            t.size += size;
            t.left += size * u64::from(w.percent) / 100;
            t.code += size * code / size.min(TRIAL as u64).max(1);
        }
    }
    /// The same for all pieces, which are text to be sorted: up to `prose` bytes where most of it is that.
    fn add_text(&mut self, most: u64, prose: u64) {
        let mut first = 0;
        while first < self.works.len() {
            // so many pieces have room in a block of this size, with how much of that is prose, and how much is not
            let reach = |most: u64| {
                let (mut n, mut of) = (0, [0; 2]);
                for w in &self.works[first..] {
                    let size = u64::from(w.piece.size);
                    if n != 0 && of[0] + of[1] + size > most {
                        break;
                    }
                    n += 1;
                    of[usize::from(w.look != Look::Prose)] += size;
                }
                (n, of)
            };
            let (n, of) = reach(prose);
            let (n, most) = if of[0] > of[1] { (n, prose) } else { (reach(most).0, most) };
            self.add_blocks(Way::Sorted, Lane::Text, first, first + n, most);
            first += n;
        }
    }
    /// The longest tasks come first. In the archive the blocks lie as they will probably be ready, so that few of them have
    /// to wait for others in memory. That is worked out for a certain number of threads, whatever there are: the archive
    /// must not depend on it.
    fn put_in_order(&mut self) {
        self.tasks.sort_by_key(|t| core::cmp::Reverse(t.cost()));
        const THREADS: usize = 28; // some of 32 stay free at first
        let mut busy = [0u64; THREADS];
        let mut end_of = |t: &Task| {
            let first = busy.iter_mut().min_by_key(|x| **x).unwrap(); // the first of the least
            // whoever is ready sooner than expected only waits itself, but for one that is late all behind it have to wait
            let end = *first + t.cost_at_most();
            *first += t.cost();
            end
        };
        let ends: Vec<u64> = heap::gather(self.tasks.iter().map(&mut end_of));
        let mut order: Vec<usize> = heap::gather(0..self.tasks.len());
        order.sort_by_key(|&i| ends[i]);
        self.places = heap::filled(0, order.len());
        for (place, i) in order.into_iter().enumerate() {
            self.places[i] = place;
        }
    }
}

/// Blocks and checksums that nobody has begun yet: how many there are is only known after a while.
const UNKNOWN: i64 = 1 << 40;

/// What it takes to make a piece of text ready to be sorted.
#[derive(Default)]
struct Room {
    raw: Buffer<u8>,
    narrow: Buffer<u8>,
    tokens: Buffer<u8>,
    repeats: lzp::Workspace,
}

struct Direct<'a> {
    p: &'a Pieces<'a>,
    /// Where the bytes come from if they are not in memory.
    read: Option<Read<'a>>,
    /// Checksums that are still to be made.
    leaves: &'a [AtomicU64],
    nearly_done: Option<&'a (dyn Fn() + Sync)>,
    manner: Manner,
    arenas: &'a Stock<Arena>,
    /// For the pieces of blocks that threads share.
    rooms: Stock<Room>,
    words: OnceLock<Dictionary>,
    to_begin: AtomicI64,
    /// What large blocks count beyond that when it comes to how much of the group is left.
    more: AtomicI64,
    told: AtomicBool,
}

/// What a task does with its pieces: nobody else uses them at the time.
type Own<'a> = &'a mut [Work];

impl<'a> Direct<'a> {
    /// For a group in memory.
    fn new(p: &'a Pieces<'a>, manner: Manner, arenas: &'a Stock<Arena>) -> Self {
        Self {
            p,
            read: None,
            leaves: &[],
            nearly_done: None,
            manner,
            arenas,
            rooms: Stock::new(),
            words: OnceLock::new(),
            to_begin: AtomicI64::new(UNKNOWN),
            more: AtomicI64::new(0),
            told: AtomicBool::new(false),
        }
    }
    /// Those of text, if there are any.
    fn words(&self) -> Option<&Dictionary> {
        self.words.get().filter(|w| !w.is_empty())
    }

    /// Copies a stretch of live data out of the file.
    fn copy(&self, read: Read, offset: u64, to: &mut [u8]) {
        let mut done = 0;
        self.p.live.each(offset, to.len() as u64, |at, n| {
            read(at, &mut to[done..done + n as usize]);
            done += n as usize;
        });
    }

    // ---- decisions

    /// If the group lies in one file, pieces end where the leaves of its checksum do: whoever reads one then has all it
    /// takes to make the checksum as well.
    fn cut(&self, e: &Extent, size: u64, out: &mut Vec<Work>) {
        if self.p.files.len() != 1 {
            return Pieces::cut(e, size, out, true);
        }
        let live = &self.p.live;
        let step = size.min(HASH_LEAF as u64);
        let (mut at, end) = (e.offset, e.offset + e.size);
        while at < end {
            let border = live.live_at((live.raw_at(at) / step + 1) * step);
            let stop = border.clamp(at + 1, end);
            let size_here = stop - at;
            let prose = if e.prose * 4 > e.size * 3 { size_here } else { 0 };
            Pieces::cut(&Extent { offset: at, size: size_here, look: e.look, prose }, size, out, true);
            at = stop;
        }
    }

    fn plan_text(&self, extents: &[Extent], survey: &Survey) -> Plan {
        let mut plan = Plan::default();
        let total: u64 = extents.iter().map(|e| e.size).sum();
        let sorted = self.manner.text != 0;
        // small amounts are cut finer, so that many threads have something to do
        let block = match (sorted, self.manner.strong) {
            (true, _) => (total / 8).clamp(3 * M / 2, self.manner.text),
            // So little that most threads have nothing to do. Then blocks may be so large that small files see each other.
            (false, true) if total <= 8 * M => 3 * M,
            _ => quick::MAX_BLOCK as u64,
        };
        for e in extents {
            self.cut(e, M.min(block / 2), &mut plan.works);
        }
        self.p.look_closer(&mut plan.works, survey);
        if sorted {
            plan.add_text(block, self.manner.prose);
        } else {
            let way = if self.manner.strong { Way::Strong } else { Way::Quick };
            plan.add_blocks(way, Lane::Text, 0, plan.works.len(), block);
        }
        plan
    }

    /// If there is a `certain`, it gets the blocks for which no sample has to be tried, before that is done for the
    /// others. Pieces that need to see each other come apart from the blocks.
    fn plan_binary(
        &self, extents: &[Extent], survey: &Survey, certain: Option<&mut dyn FnMut(Plan) -> Res>,
    ) -> Res<(Plan, Vec<Work>)> {
        let p = self.p;
        let mut works = Vec::new();
        // The less there is, the finer it is cut: no block may take longer than all others together do with many threads.
        let step = if (p.raw.len() as u64) < 64 * M { M / 2 } else { M };
        const { assert!(quick::MAX_BLOCK as u64 == M) };
        // It takes a while to find out whether something is a table, and most of what a compiler leaves behind is none. The pieces of a large file are mostly alike, and what is different often comes at its end. So only some of them are asked at
        // first, and those between two of these if one is a table.
        const MANY: usize = 8;
        const EVERY: usize = 4;
        let mut waits: Vec<bool> = Vec::new();
        for e in p.end_at_files(extents) {
            let first = works.len();
            self.cut(&e, step, &mut works);
            let count = works.len() - first;
            waits.add_each((0..count).map(|i| count > MANY && i % EVERY != 0 && i + 2 < count));
        }
        p.look_closer(&mut works, survey);
        // A sample from the middle of every piece. It begins at a multiple of 64, so that numbers begin at the same places as
        // counted from the beginning of the piece.
        /// Whoever samples holds the owner of the group. Also says where the sample begins.
        unsafe fn sample<'b>(p: &Pieces, w: &Work, most: usize, room: &'b mut Buffer<u8>) -> (&'b [u8], usize) {
            let size = w.piece.size as usize;
            let place = size.saturating_sub(most) / 2 & !63;
            (p.live.view(p.raw, w.piece.offset + place as u64, size.min(most), room), place)
        }
        let place = |w: &Work| (w.piece.size as usize).saturating_sub(TRIAL) / 2 & !63;
        let copy_of = |w: &Work, from: usize, to: &mut [u8]| {
            let mut room = Buffer::new();
            let offset = w.piece.offset + from as u64;
            to.copy_from_slice(unsafe { p.live.view(p.raw, offset, to.len(), &mut room) });
        };
        p.job.pool.each_of(&mut works, Priority::Urgent, |i, w| {
            if let Some((shape, is_sound)) = p.shape_of(&w.piece) {
                (w.shape, w.is_sound, w.is_picture) = (Some(shape.moved(place(w))), is_sound, !is_sound);
            }
            if w.look == Look::Random || w.shape.is_some() {
                return Ok(());
            }
            p.job.check()?;
            let _span = trace::span("find code");
            thread_local!(static ROOM: PerThread<Buffer<u8>> = const { PerThread::new() });
            PerThread::with(&ROOM, |room| {
                let (bytes, at) = unsafe { sample(p, w, TRIAL, room) };
                Pieces::find_code(bytes, p.place_in_file(&w.piece).wrapping_add(at as u32), &mut w.regions);
                if w.regions.is_empty() {
                    let copy = |from: usize, to: &mut [u8]| copy_of(w, from, to);
                    let size = w.piece.size as usize;
                    let shape = Pieces::guess_shape(size, at, bytes, &copy, self.arenas, false);
                    if shape.is_none() && !waits[i] {
                        w.table = Pieces::find_table(size, bytes, &copy, self.arenas);
                    }
                    w.shape = shape;
                }
            });
            Ok(())
        })?;
        let (mut between, mut before) = (Vec::new(), 0);
        for here in (0..works.len()).filter(|&i| !waits[i]) {
            if works[before].table.is_some() || works[here].table.is_some() {
                between.add_each((before + 1..here).filter(|&i| waits[i]));
            }
            before = here;
        }
        let pieces = Apart::new(&mut works);
        p.job.pool.each(between.len(), Priority::Urgent, |k| {
            p.job.check()?;
            let w = unsafe { pieces.at(between[k]) };
            if w.look != Look::Random && w.shape.is_none() && w.regions.is_empty() {
                let mut room = Buffer::new();
                let (bytes, _) = unsafe { sample(p, w, TRIAL, &mut room) };
                w.table =
                    Pieces::find_table(w.piece.size as usize, bytes, &|from, to| copy_of(w, from, to), self.arenas);
            }
            Ok(())
        })?;
        let total: u64 = works.iter().map(|w| u64::from(w.piece.size)).sum();
        let most_sorted = (total / 64).clamp(step, self.manner.table.max(step));
        let strong = self.manner.strong;
        // What follows each other and is of the same kind shares blocks.
        let arrange = |parties: &[Party], works: Apart<Work>, belongs: &dyn Fn(&Party) -> bool| {
            let mut plan = Plan::default();
            let (mut way, mut lane, mut first) = (Way::Sorted, Lane::Stored, 0);
            let close = |plan: &mut Plan, way: Way, lane: Lane, first: &mut usize| {
                let most = match way {
                    Way::Sorted => most_sorted,
                    Way::Stored => 4 * M,
                    Way::Samples => 1,
                    Way::Strong | Way::Quick => quick::MAX_BLOCK as u64,
                };
                plan.add_blocks(way, lane, *first, plan.works.len(), most);
                *first = plan.works.len();
            };
            for x in parties.iter().filter(|x| belongs(x)) {
                let (now, into) = match x.fate {
                    Fate::Samples => (Way::Samples, Lane::Samples),
                    Fate::Table => (Way::Sorted, Lane::Table),
                    Fate::Dense => (Way::Quick, Lane::Stored),
                    Fate::Stored => (Way::Stored, Lane::Stored),
                    Fate::Matched | Fate::Scattered => (if strong { Way::Strong } else { Way::Quick }, Lane::Code),
                };
                if now != way || into != lane {
                    close(&mut plan, way, lane, &mut first);
                }
                (way, lane) = (now, into);
                for w in unsafe { works.part(x.first, x.last - x.first) } {
                    (w.percent, w.is_open) = (x.percent, x.is_open);
                    plan.works.add(core::mem::take(w));
                }
            }
            close(&mut plan, way, lane, &mut first);
            plan
        };
        let early = certain.is_some();
        let mut certain = certain;
        let mut hand_over = |parties: &[Party], works: Apart<Work>| match &mut certain {
            Some(certain) => certain(arrange(parties, works, &|x| !x.asked)),
            None => Ok(()),
        };
        let least = if self.manner.table != 0 { M } else { NEVER };
        let parties = p.decide(
            survey,
            &mut works,
            |w, most, room| unsafe { sample(p, w, most, room) },
            TRIAL,
            least,
            Asking { effort: lz::Effort::Quick, together: 4 << 20, try_all: false },
            self.arenas,
            Some(&mut hand_over),
        )?;
        // if there is no more of them than a block has, that sees them all anyway
        let bytes = |x: &Party| works[x.first..x.last].iter().map(|w| u64::from(w.piece.size)).sum::<u64>();
        let all: u64 = parties.iter().filter(|x| x.fate == Fate::Scattered).map(bytes).sum();
        let apart = |x: &Party| x.fate == Fate::Scattered && all > quick::MAX_BLOCK as u64;
        let mut scattered = Vec::new();
        for x in parties.iter().filter(|x| apart(x)) {
            for w in &mut works[x.first..x.last] {
                w.percent = x.percent;
                scattered.add(core::mem::take(w));
            }
        }
        Ok((arrange(&parties, Apart::new(&mut works), &|x| (x.asked || !early) && !apart(x)), scattered))
    }

    // ---- work

    /// The bytes of a piece, in memory of its own or not. Makes its checksum as well, if it is that kind of piece.
    fn open<'b>(&self, w: &Work, room: &'b mut Buffer<u8>) -> &'b [u8] {
        let (offset, size) = (w.piece.offset, w.piece.size as usize);
        let Some(read) = self.read else {
            // Memory that nobody keeps may be there or not: better to notice that every time.
            assert!(w.owner.is_some(), "nobody keeps the group's memory");
            return unsafe { self.p.live.view(self.p.raw, offset, size, room) };
        };
        let Some(leaf) = w.leaf else {
            room.resize(size);
            self.copy(read, offset, room);
            room.clear_slack();
            return room;
        };
        self.read_leaf(read, leaf, room);
        &room[self.p.live.raw_at(offset) as usize - leaf * HASH_LEAF..][..size]
    }
    /// Reads all of a leaf and makes its checksum.
    fn read_leaf(&self, read: Read, leaf: usize, room: &mut Buffer<u8>) {
        let at = leaf * HASH_LEAF;
        room.resize(HASH_LEAF.min(self.p.raw.len() - at));
        read(at as u64, room);
        room.clear_slack();
        self.leaves[leaf].store(hash_leaf(room, 0), Ordering::Relaxed);
    }
    /// Nobody needs the group's memory for these pieces any more. The next group may be waiting for it.
    fn let_go(own: Own) {
        for w in own {
            w.owner = None;
        }
    }
    /// Text in UTF-16 becomes UTF-8.
    fn narrowed<'b>(w: &mut Work, bytes: &'b [u8], room: &'b mut Buffer<u8>) -> &'b [u8] {
        if !w.wide {
            return bytes;
        }
        let _span = trace::span("narrow");
        room.resize(wide::narrow_bound(bytes.len()) + SLACK);
        let size = unsafe { wide::narrow(bytes, room.mut_ptr(), &mut Vec::new()) };
        if size == 0 {
            return bytes;
        }
        w.piece.transform |= NARROW;
        w.piece.narrow = size as u32;
        &room[..size]
    }

    /// To be called by every task, with 1. Tells whoever is waiting for it that the group is nearly done.
    fn begin(&self, tasks: i64) {
        let left = self.to_begin.fetch_sub(tasks, Ordering::AcqRel) - tasks + self.more.load(Ordering::Acquire);
        let Some(nearly_done) = self.nearly_done else { return };
        if left <= 2 * self.p.job.pool.size() as i64 && !self.told.swap(true, Ordering::AcqRel) {
            nearly_done();
        }
    }
    fn make(&self, t: &Task, place: usize, own: Own, slot: Slot, coder: &Coder) -> Res {
        self.more.fetch_sub(t.more(), Ordering::AcqRel);
        self.begin(1);
        self.p.job.check()?;
        let mut lane = t.lane;
        let (payload, codec) = {
            let arena = self.arenas.take();
            let _use = unsafe { arena.enter() };
            match t.way {
                Way::Sorted if t.is_large() => (Payload::Own(self.sort_together(t, own, coder)?), Codec::Sorted),
                Way::Sorted => (Payload::Own(self.sort(t, own)?), Codec::Sorted),
                Way::Strong => (Payload::Own(self.matches(t, own)), Codec::Lz),
                Way::Quick => (Payload::Own(self.matches(t, own)), Codec::Quick),
                Way::Samples => {
                    let (payload, codec) = self.predict(&mut own[0])?;
                    if matches!(codec, Codec::Lz | Codec::Quick) {
                        lane = Lane::Code;
                    }
                    (Payload::Own(payload), codec)
                }
                Way::Stored => (self.store_as_it_is(t, own), Codec::Stored),
            }
        };
        let pieces: Vec<Piece> = heap::gather(own.iter().map(|w| w.piece));
        let block = Pieces::finish(codec, lane, pieces, payload.bytes());
        self.p.job.done(t.size);
        self.p.sequence.put(slot, place, block, payload)
    }

    // Memory is taken and given back like plates from a pile, so that every step works on what the one before has left in
    // the cache.

    fn sort(&self, t: &Task, own: Own) -> Res<Buffer<u8>> {
        let room: usize = own.iter().map(|w| lzp::bound(w.piece.size as usize)).sum();
        let mut plain = Buffer::<u8>::with_size(room + SLACK);
        let n = self.prepare_to_sort(t, own, &mut plain, &mut Room::default());
        plain[n..n + SLACK].fill(0);
        let mut sorted = Buffer::<u8>::with_size(n + SLACK);
        let mut starts = [0; bwt::MAX_LANES];
        let starts = &mut starts[..lanes_for(n)];
        {
            let _span = trace::span("sort");
            let mut space = bwt::Workspace::default();
            unsafe { bwt::forward(plain.ptr(), n, sorted.mut_ptr(), starts, &mut space) };
        }
        self.p.job.check()?;
        let _span = trace::span("runs");
        let parts = ((n + SORTED_PART / 2) / SORTED_PART).max(1);
        let mut out = Buffer::<u8>::with_size(runs::bound(n) + parts * 1024);
        let mut space = runs::Workspace::default();
        let (mut sizes, mut to) = (vec![0; parts], 0);
        for (k, coded) in sizes.iter_mut().enumerate() {
            let (a, b) = (part_begin(n, k, parts), part_begin(n, k + 1, parts));
            let size = unsafe { runs::encode(sorted.ptr().add(a), b - a, out.mut_ptr().add(to), &mut space) };
            if size < b - a {
                *coded = size; // 0: goes out as it is
                to += size;
            }
        }
        let mut rest = &out[..to];
        let coded: Vec<&[u8]> = sizes.iter().map(|&size| rest.split_off(..size).unwrap()).collect();
        if capture::wanted() {
            record_sorting(t.lane, &plain[..n], &sorted[..n], &coded);
        }
        Ok(sorted_payload(&sorted[..n], starts, &coded))
    }
    /// The same for a large block of text, with all threads that have nothing else to do.
    fn sort_together(&self, t: &Task, own: Own, coder: &Coder) -> Res<Buffer<u8>> {
        const HELPERS: usize = 4;
        // where each piece begins, as long as nobody knows what becomes of those before it
        let mut room = 0;
        let begins: Vec<usize> = heap::gather(own.iter().map(|w| {
            let begin = room;
            room += lzp::bound(w.piece.size as usize) + SLACK;
            begin
        }));
        let mut text = Buffer::<u8>::with_size(room);
        let (pieces, places) = (Apart::new(&mut *own), Apart::new(&mut text[..]));
        self.p.job.pool.each(pieces.len(), Priority::Normal, |i| {
            self.p.job.check()?;
            // the room goes on to others, so it is not from the arena of whoever waits here
            let _lasting = outside();
            let end = begins.get(i + 1).copied().unwrap_or(room);
            let (piece, to) = unsafe { (pieces.part(i, 1), places.part(begins[i], end - begins[i])) };
            self.prepare_to_sort(t, piece, to, &mut self.rooms.take());
            Ok(())
        })?;
        let mut n = 0;
        for (w, begin) in own.iter().zip(&begins) {
            let size = w.piece.coded as usize;
            text.copy_within(*begin..*begin + size, n);
            n += size;
        }
        text[n..n + SLACK].fill(0);
        Ok(coder.sort_text(&text[..n + SLACK], t.lane, SORTED_PART, HELPERS)?.1)
    }
    /// Puts the pieces one behind the other, with words replaced and repeats taken out. Returns the size.
    fn prepare_to_sort(&self, t: &Task, own: Own, to: &mut [u8], room: &mut Room) -> usize {
        let Room { raw, narrow, tokens, repeats } = room;
        let mut done = 0;
        for w in &mut *own {
            let mut now = self.open(w, raw);
            if t.lane == Lane::Table {
                // what precedes a value says more about it than what follows
                tokens.resize(now.len());
                for (to, from) in tokens.iter_mut().zip(now.iter().rev()) {
                    *to = *from;
                }
                tokens.clear_slack();
                now = tokens;
                w.piece.transform |= REVERSED;
            } else {
                now = Self::narrowed(w, now, narrow);
                if let Some(words) = self.words() {
                    let _span = trace::span("words");
                    tokens.resize(Dictionary::bound(now.len()) + SLACK);
                    let size = unsafe { words.encode(now, w.separators, tokens.mut_ptr()) };
                    if size < now.len() {
                        w.piece.transform |= WORDS;
                        now = &tokens[..size];
                    }
                }
            }
            let _span = trace::span("repeats");
            let at = to[done..].as_mut_ptr();
            let mut size = unsafe { lzp::encode(now.as_ptr(), now.len(), lzp::LZP_SHORTEST, at, repeats, true) };
            if size + size / 256 < now.len() {
                w.piece.transform |= REPEATS;
            } else {
                size = now.len();
                to[done..done + size].copy_from_slice(now);
            }
            w.piece.coded = size as u32;
            done += size;
        }
        Self::let_go(own);
        done
    }

    fn matches(&self, t: &Task, own: Own) -> Buffer<u8> {
        let (mut room, mut n) = (0, 0);
        // replaced words may take more than there was, until that is noticed
        for w in &*own {
            room = room.max(n + Dictionary::bound(w.piece.size as usize));
            n += w.piece.size as usize;
        }
        let mut plain = Buffer::<u8>::with_size(room + SLACK);
        // what stands beside programs is a quarter of them, usually
        let mut sides = ByteWriter::with_room(if t.code != 0 { n / 2 } else { 0 });
        let n = self.prepare_to_match(t, own, &mut plain, &mut sides);
        plain[n..n + SLACK].fill(0);
        let _span = trace::span("matches");
        let strong = t.way == Way::Strong;
        let bound = if strong { lz::bound(n) } else { quick::bound(n) };
        let mut coded = Buffer::<u8>::with_size(bound + SLACK);
        let (from, to) = (plain.ptr(), coded.mut_ptr());
        let packed = unsafe {
            if strong {
                let of = if t.lane == Lane::Text { lz::Contents::Text } else { lz::Contents::Other };
                lz::encode(from, 0, n, of, &[], lz::Effort::Quick, to, &mut lz::Workspace::default())
            } else {
                quick::encode(from, n, to, &mut quick::Workspace::default())
            }
        };
        if capture::wanted() {
            let name = format!("{}.{}", if strong { "lz1" } else { "quick" }, name_of(t.lane));
            capture::put(&name, &[0, n as u32, if packed == 0 { n } else { packed } as u32], &plain[..n]);
        }
        matched_payload(&plain[..n], &coded[..packed], &sides)
    }
    fn prepare_to_match(&self, t: &Task, own: Own, to: &mut [u8], sides: &mut ByteWriter) -> usize {
        let (mut raw, mut narrow) = (Buffer::new(), Buffer::new());
        let mut done = 0;
        for w in &mut *own {
            let now = self.open(w, &mut raw);
            let now = Self::narrowed(w, now, &mut narrow);
            let to = &mut to[done..];
            let mut size = now.len();
            let mut there = false; // whether `to` has it already
            if t.lane == Lane::Text {
                if let Some(words) = self.words() {
                    let _span = trace::span("words");
                    let k = unsafe { words.encode(now, w.separators, to.as_mut_ptr()) };
                    if k < size {
                        size = k;
                        w.piece.transform |= WORDS;
                        there = true;
                    }
                }
            } else if t.lane == Lane::Code {
                {
                    let _span = trace::span("find code");
                    Pieces::find_code(now, self.p.place_in_file(&w.piece), &mut w.regions);
                }
                let _span = trace::span("filter");
                let mut late = None;
                {
                    // The filter needs several times as much memory as the piece, but only here: the search for matches gets the same.
                    let _stage = unsafe { stage() };
                    let mut filter = Filter::default();
                    // of a piece never more is left than there was, and behind the last one there is some room
                    assert!(to.len() >= now.len() + SLACK);
                    let (done, left) =
                        unsafe { filter.run_to(now, self.p.place_in_file(&w.piece), &w.regions, to.as_mut_ptr()) };
                    if done != 0 {
                        size = left;
                        w.piece.transform = done;
                        there = true;
                        // What takes more room now would lose it with this step.
                        if sides.has_room_for(filter.side.len()) {
                            sides.sized(&filter.side);
                        } else {
                            let _lasting = outside();
                            late = Some(filter.side.clone());
                        }
                    }
                }
                if let Some(late) = late {
                    sides.sized(&late);
                }
            }
            if !there {
                to[..size].copy_from_slice(now);
            }
            w.piece.coded = size as u32;
            done += size;
        }
        Self::let_go(own);
        done
    }

    /// A piece that is a block of its own, with a search for matches and nothing else.
    fn match_alone(&self, bytes: &[u8]) -> (Buffer<u8>, Codec) {
        let _span = trace::span("matches");
        let (n, strong) = (bytes.len(), self.manner.strong);
        let mut coded = Buffer::<u8>::with_size(if strong { lz::bound(n) } else { quick::bound(n) } + SLACK);
        let (from, to, of) = (bytes.as_ptr(), coded.mut_ptr(), lz::Contents::Other);
        let packed = unsafe {
            match strong {
                true => lz::encode(from, 0, n, of, &[], lz::Effort::Quick, to, &mut lz::Workspace::default()),
                false => quick::encode(from, n, to, &mut quick::Workspace::default()),
            }
        };
        let payload = matched_payload(bytes, &coded[..packed], &ByteWriter::new());
        (payload, if strong { Codec::Lz } else { Codec::Quick })
    }

    fn predict(&self, w: &mut Work) -> Res<(Buffer<u8>, Codec)> {
        let mut raw = Buffer::new();
        let bytes = self.open(w, &mut raw);
        w.piece.coded = w.piece.size;
        if let Some(table) = w.table.take() {
            let _span = trace::span("columns");
            let mut best =
                table_payload(bytes, &table.0, &mut columns::Workspace::default()).map(|x| (x, Codec::Columns));
            let is_kept = |x: &(Buffer<u8>, Codec)| !is_no_promise_kept(x.0.len(), w.piece.size, w.percent);
            if w.is_open || !best.as_ref().is_some_and(is_kept) {
                let other = self.match_alone(bytes);
                // LZ is much quicker to unpack
                best = best.filter(|x| x.0.len() * 100 < other.0.len() * 97).or(Some(other));
            }
            w.owner = None;
            return Ok(best.unwrap());
        }
        let _span = trace::span("samples");
        // The sample was taken somewhere in the middle: where the first number begins shows here. What the pieces have agreed
        // on stays.
        let mut shape = w.shape.unwrap();
        if let Some((known, _)) = self.p.shape_of(&w.piece) {
            shape = known;
        } else if let Some(here) = samples::guess(bytes).all().find(|x| x.is_like(&shape)) {
            shape.skip = here.skip;
            if shape.row == 0 {
                shape.row = here.row;
            }
        }
        let payload = samples_payload(bytes, &shape, &mut Buffer::new(), &mut samples::Workspace::default());
        if capture::wanted() {
            record_samples(bytes, &[shape], payload.as_ref().map_or(0, |p| p.len()));
        }
        let mut best = (payload?, Codec::Samples);
        // sounds are not tried beforehand at these levels
        let is_kept = match w.is_sound {
            true => best.0.len() * 100 <= bytes.len() * 97,
            false => !is_no_promise_kept(best.0.len(), w.piece.size, w.percent),
        };
        // numbers of which hardly anything is left repeat themselves, like the tone of a telephone
        let repeats = best.0.len() * 10 < bytes.len() && self.p.has_little();
        if repeats || !is_kept {
            let other = self.match_alone(bytes);
            if other.0.len() < best.0.len() {
                best = other;
            }
        }
        w.owner = None;
        Ok(best)
    }

    fn store_as_it_is(&self, t: &Task, own: Own) -> Payload {
        let _span = trace::span("stored");
        let _lasting = outside();
        own.iter_mut().for_each(|w| w.piece.coded = w.piece.size);
        // nothing has to be copied if it lies in memory in one piece
        let begin = own[0].piece.offset;
        let is_one = own.iter().try_fold(begin, |at, w| (w.piece.offset == at).then_some(at + u64::from(w.piece.size)));
        if self.read.is_none()
            && let Some(at) = is_one.and_then(|end| self.p.live.in_one_piece(begin, end - begin))
        {
            let there = RawBytes::new(unsafe { self.p.raw.ptr().add(at as usize) }, t.size as usize);
            let owner = own[0].owner.clone().expect("nobody keeps the group's memory");
            Self::let_go(own);
            return Payload::There(there, owner);
        }
        let (mut payload, mut room) = (Buffer::<u8>::with_size(t.size as usize), Buffer::new());
        let mut done = 0;
        for w in &mut *own {
            let to = &mut payload[done..done + w.piece.size as usize];
            match self.read {
                Some(read) if w.leaf.is_none() => self.copy(read, w.piece.offset, to),
                _ => to.copy_from_slice(self.open(w, &mut room)),
            }
            done += to.len();
        }
        Self::let_go(own);
        Payload::Own(payload)
    }

    // ---- checksums of what comes from a file

    /// Finds a piece in every leaf that has none yet: whoever reads that one reads the rest of the leaf as well. `least`:
    /// how much of the leaf the piece must have.
    fn assign_leaves(&self, works: &mut [Work], least: u32, done: &mut [bool]) {
        if done.is_empty() {
            return;
        }
        let mut best = heap::filled((0, 0), done.len()); // piece and size
        for (i, w) in works.iter().enumerate() {
            let x = &w.piece;
            let begin = self.p.live.raw_at(x.offset);
            let last = self.p.live.raw_at(x.offset + u64::from(x.size) - 1);
            let leaf = begin as usize / HASH_LEAF;
            // it has to lie there in one piece
            if last - begin != u64::from(x.size) - 1 || last as usize / HASH_LEAF != leaf {
                continue;
            }
            if x.size > best[leaf].1 {
                best[leaf] = (i, x.size);
            }
        }
        for (leaf, (i, size)) in best.into_iter().enumerate() {
            if !done[leaf] && size != 0 && size >= least {
                works[i].leaf = Some(leaf);
                done[leaf] = true;
            }
        }
    }
    fn hash(&self, leaf: usize) {
        self.begin(1);
        let _span = trace::span("hash");
        if let Some(read) = self.read {
            let arena = self.arenas.take();
            let _use = unsafe { arena.enter() };
            self.read_leaf(read, leaf, &mut Buffer::new());
        }
    }

    // ---- everything together

    /// Makes some checksums and then the blocks of a plan, the longest first.
    fn carry_out(&self, mut plan: Plan, slot: Slot, priority: Priority, owner: Arc<Owner>, leaves: &[usize]) -> Res {
        plan.put_in_order();
        let blocks = plan.tasks.len();
        self.p.sequence.expect(slot, blocks)?;

        // from here on only the pieces that still need the group's memory keep it
        for w in &mut plan.works {
            w.owner = Some(owner.clone());
        }
        drop(owner);
        self.more.fetch_add(plan.tasks.iter().map(Task::more).sum(), Ordering::AcqRel);
        let works = Apart::new(&mut plan.works);
        let coder = for_large_blocks(self.p);
        let make = |i: usize| {
            let t = &plan.tasks[i];
            // every piece belongs to one block
            let own = unsafe { works.part(t.first, t.last - t.first) };
            self.make(t, plan.places[i], own, slot, &coder)
        };
        // these take longest, so they come first
        let large = plan.tasks.iter().take_while(|t| t.is_large());
        let pieces = plan.tasks.iter().filter(|t| t.is_large()).map(|t| t.last - t.first).sum();
        let (large, next) = (large.count(), AtomicUsize::new(0));
        let at_once = large.min(LARGE_AT_ONCE);
        self.rooms.expect(pieces);
        self.p.job.pool.each_apart(leaves.len() + at_once + blocks - large, priority, |i| {
            if let Some(&leaf) = leaves.get(i) {
                self.hash(leaf);
                return Ok(());
            }
            let i = i - leaves.len();
            if i >= at_once {
                return make(large + i - at_once);
            }
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= large {
                    return Ok(());
                }
                make(i)?;
            }
        })
    }

    fn run(
        &self, from: &RawGroup, survey: &Survey, owner: Arc<Owner>, view: Option<Arc<Owner>>,
        dictionary: Aside<'_, Dictionary>,
    ) -> Res {
        let p = self.p;
        self.arenas.expect(1 << 20); // so that none is given up before it is known how many it takes
        let (plain, binary): (Vec<Extent>, Vec<Extent>) = p.extents(survey).into_iter().partition(|e| e.look.is_text());
        let amount: u64 = plain.iter().map(|e| e.size).sum();
        let little = self.manner.text != 0 && from.alone && PATIENCE.has_little_text(amount, p.live.size());
        // What is certain is begun while the rest is still being tried, so it can go to the file first.
        const CERTAIN: Slot = Slot::Table;
        const TRIED: Slot = Slot::Code;
        const SCATTERED: Slot = Slot::Stored;
        for slot in Slot::ALL {
            let of_text = little && matches!(slot, Slot::MatchedText | Slot::MixedText);
            if !of_text && !matches!(slot, Slot::Dictionary | Slot::Text | TRIED | CERTAIN | SCATTERED) {
                p.sequence.expect(slot, 0)?;
            }
        }
        let mut text = Plan::default();
        if little {
            for e in &plain {
                self.cut(e, (amount / 32).clamp(M / 2, M), &mut text.works);
            }
            p.look_closer(&mut text.works, survey);
        } else {
            text = self.plan_text(&plain, survey);
        }
        let mut done = heap::filled(false, self.leaves.len());
        self.assign_leaves(&mut text.works, HASH_LEAF as u32 / 2, &mut done);
        // for all that takes several steps: what becomes of the rest, and what is little
        let some_free = p.job.pool.keep_some_free();
        let free_for_text = little.then(|| p.job.pool.keep_some_free());
        let mut blocks = text.tasks.len();
        let gap = text.tasks.is_empty();
        std::thread::scope(|scope| {
            // Text takes longest, so it goes before everything else as soon as its words are known.
            let kept = owner.clone();
            let texts = Aside::new(scope, move || {
                let found = dictionary.get()?;
                let words = self.words.get_or_init(|| found);
                std::thread::scope(|scope| {
                    let other = Aside::new(scope, || put_dictionary(pack_words(words), p.sequence))?;
                    let done = match free_for_text {
                        Some(some_free) => self.make_little_text(text.works, words, kept, some_free),
                        None => self.carry_out(text, Slot::Text, Priority::High, kept, &[]),
                    };
                    done.and(other.get())
                })
            })?;
            // Without text, most threads would have to wait while samples are tried. But programs need no trial, so they can
            // begin.
            let mut early = None;
            let mut begin_early = |mut plan: Plan| {
                if plan.tasks.is_empty() {
                    return p.sequence.expect(CERTAIN, 0);
                }
                self.assign_leaves(&mut plan.works, 0, &mut done);
                blocks += plan.tasks.len();
                let owner = owner.clone();
                let work = move || self.carry_out(plan, CERTAIN, Priority::Normal, owner, &[]);
                early = Some(Aside::new(scope, work)?);
                Ok(())
            };
            if !gap {
                p.sequence.expect(CERTAIN, 0)?;
            }
            let certain: Option<&mut dyn FnMut(Plan) -> Res> = if gap { Some(&mut begin_early) } else { None };
            let (mut others, mut scattered) = self.plan_binary(&binary, survey, certain)?;
            drop(view);
            self.assign_leaves(&mut others.works, 0, &mut done);
            self.assign_leaves(&mut scattered, 0, &mut done);
            let leaves: Vec<usize> = heap::gather((0..done.len()).filter(|&i| !done[i]));
            // Whoever finds nothing more to do gives its memory back. If that was left to the end, one thread would have to do
            // it for all of them.
            self.begin(UNKNOWN - (blocks + others.tasks.len() + leaves.len()) as i64);
            if from.last {
                self.arenas.expect_at_most(self.to_begin.load(Ordering::Acquire).max(0) as usize);
            }
            // blocks of little text take longer than all others
            let priority = if gap && !little { Priority::High } else { Priority::Normal };
            for w in &mut scattered {
                w.owner = Some(owner.clone());
            }
            let streams = if scattered.is_empty() {
                drop(some_free);
                p.sequence.expect(SCATTERED, 0).map(|()| None)?
            } else {
                let work = || encode_scattered(p, scattered, SCATTERED, &|w| self.bring(w), some_free);
                Some(Aside::new(scope, work)?)
            };
            let rest = self.carry_out(others, TRIED, priority, owner, &leaves);
            let early = early.map_or(Ok(()), Aside::get);
            let streams = streams.map_or(Ok(()), Aside::get);
            texts.get().and(early).and(streams).and(rest)
        })
    }
    fn make_little_text(
        &self, mut works: Vec<Work>, words: &Dictionary, owner: Arc<Owner>, some_free: SomeFree,
    ) -> Res {
        for w in &mut works {
            w.owner = Some(owner.clone());
        }
        drop(owner);
        encode_little_text(self.p, works, words, &|w| self.bring(w), some_free)
    }
    /// For the steps of the thorough way: puts the bytes of a piece where these look for them.
    fn bring(&self, w: &mut Work) {
        let mut room = Buffer::new();
        let bytes = self.open(w, &mut room);
        let (at, size) = (bytes.as_ptr(), bytes.len());
        if room.is_empty() {
            w.data = Bytes::There(RawBytes::new(at, size));
        } else {
            let begin = at as usize - room.ptr() as usize;
            w.has(room, begin..begin + size);
        }
    }
}

/// `words`: for the text of the group.
pub fn encode_directly(
    pieces: &Pieces, from: &RawGroup, owner: Arc<Owner>, view: Option<Arc<Owner>>, survey: &Survey, level: Level,
    words: Aside<'_, Dictionary>,
) -> Res {
    let manner = match level {
        Level::Fast if from.small => SMALL_FILES,
        Level::Fast => QUICKEST,
        _ => STANDARD,
    };
    let direct = Direct {
        read: from.read,
        leaves: from.leaves,
        nearly_done: Some(from.nearly_done),
        ..Direct::new(pieces, manner, from.space)
    };
    direct.run(from, survey, owner, view, words)
}

/// Packs what hardly shrinks in the quickest way, once more from the group's memory.
pub fn encode_dense(pieces: &Pieces, works: Vec<Work>, owner: Arc<Owner>) -> Res {
    let most = quick::MAX_BLOCK as u64;
    let mut plan = Plan::default();
    for w in works {
        let e = Extent { offset: w.piece.offset, size: w.piece.size.into(), look: w.look, prose: 0 };
        Pieces::cut(&e, most, &mut plan.works, true);
    }
    plan.add_blocks(Way::Quick, Lane::Stored, 0, plan.works.len(), most);
    let arenas = Stock::new();
    arenas.expect(plan.tasks.len());
    Direct::new(pieces, QUICKEST, &arenas).carry_out(plan, Slot::Dense, Priority::Normal, owner, &[])
}
