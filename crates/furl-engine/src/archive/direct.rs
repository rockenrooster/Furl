//! The direct way to pack a group, for the levels where time counts.
//!
//! A short look at samples tells everything that one block has to know of the others. Then every block is a single task,
//! from the file or the group's memory to the finished payload. What a task works on stays in its cache, no thread waits
//! for another one, and the longest tasks come first, so that all threads run out of work at about the same time.
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use super::classify::{Look, Survey, TRIAL};
use super::group::{Owner, PATIENCE, RawBytes, RawGroup, Read};
use super::index::{CODE, Codec, Lane, NARROW, Piece, REPEATS, REVERSED, WORDS};
use super::pieces::*;
use super::thorough::{encode_little_text, encode_scattered};
use crate::Level;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::hash::{HASH_LEAF, hash_leaf};
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Stock, outside};
use crate::base::per_thread::PerThread;
use crate::base::pool::Priority;
use crate::base::{Apart, Buffer, Res, SLACK, trace};
use crate::codec::text::words::Dictionary;
use crate::codec::text::{lzp, wide};
use crate::codec::{bwt, exe, lz, quick, runs, samples};

const M: u64 = 1 << 20;

#[derive(Clone, Copy)]
struct Manner {
    // Bytes of text and of tables that are sorted together. 0: that is left to the quick codec.
    text: u64,
    table: u64,
    /// Programs get the LZ codec, with the search of the quick one.
    strong: bool,
}
const QUICKEST: Manner = Manner { text: 0, table: 0, strong: false };
/// For the quickest level if files are small: there is time for the better coder.
const SMALL_FILES: Manner = Manner { text: 0, table: 0, strong: true };
const STANDARD: Manner = Manner { text: 2 * M, table: 2 * M, strong: true };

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
    /// About how many nanoseconds it takes. What does not shrink takes longer, and so does code, because of the filter.
    fn cost(&self) -> u64 {
        const READ: [u64; 5] = [20, 5, 8, 12, 1];
        const WRITTEN: [u64; 5] = [40, 28, 0, 35, 0];
        const FILTER: u64 = 10;
        let way = self.way as usize;
        self.size * READ[way] + self.left * WRITTEN[way] + self.code * FILTER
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
    /// The longest tasks come first. In the archive the blocks lie as they will probably be ready, so that few of them have
    /// to wait for others in memory. That is worked out for a certain number of threads, whatever there are: the archive
    /// must not depend on it.
    fn put_in_order(&mut self) {
        self.tasks.sort_by_key(|t| core::cmp::Reverse(t.cost()));
        const THREADS: usize = 32;
        let mut busy = [0u64; THREADS];
        let mut end_of = |t: &Task| {
            let first = busy.iter_mut().min_by_key(|x| **x).unwrap(); // the first of the least
            *first += t.cost();
            *first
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

#[derive(Default)]
struct Filter {
    encoder: exe::Encoder,
    main: Buffer<u8>,
    side: Vec<u8>,
}

/// Blocks and checksums that nobody has begun yet: how many there are is only known after a while.
const UNKNOWN: i64 = 1 << 40;

struct Direct<'a> {
    p: &'a Pieces<'a>,
    /// Where the bytes come from if they are not in memory.
    read: Option<Read<'a>>,
    /// Checksums that are still to be made.
    leaves: &'a [AtomicU64],
    nearly_done: Option<&'a (dyn Fn() + Sync)>,
    manner: Manner,
    arenas: &'a Stock<Arena>,
    words: OnceLock<Dictionary>,
    filters: Stock<Filter>,
    to_begin: AtomicI64,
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
            words: OnceLock::new(),
            filters: Stock::new(),
            to_begin: AtomicI64::new(UNKNOWN),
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
        let way = match (sorted, self.manner.strong) {
            (true, _) => Way::Sorted,
            (false, true) => Way::Strong,
            _ => Way::Quick,
        };
        plan.add_blocks(way, Lane::Text, 0, plan.works.len(), block);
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
        for e in p.end_at_files(extents) {
            self.cut(&e, step, &mut works);
        }
        p.look_closer(&mut works, survey);
        // A sample from the middle of every piece. It begins at a multiple of 64, so that numbers begin at the same places as
        // counted from the beginning of the piece.
        const WHOLE: u32 = TRIAL as u32;
        let place = |w: &Work| w.piece.size.saturating_sub(WHOLE) / 2 & !63;
        /// Whoever samples holds the owner of the group.
        unsafe fn sample<'b>(p: &Pieces, w: &Work, place: u32, room: &'b mut Buffer<u8>) -> &'b [u8] {
            let size = w.piece.size.min(WHOLE) as usize;
            p.live.view(p.raw, w.piece.offset + u64::from(place), size, room)
        }
        p.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            w.shape = p.shape_of(&w.piece).map(|s| s.moved(place(w) as usize));
            w.is_sound = w.shape.is_some();
            if w.look == Look::Random || w.is_sound {
                return Ok(());
            }
            p.job.check()?;
            let _span = trace::span("find code");
            thread_local!(static ROOM: PerThread<Buffer<u8>> = const { PerThread::new() });
            PerThread::with(&ROOM, |room| {
                let at = place(w);
                let bytes = unsafe { sample(p, w, at, room) };
                Pieces::find_code(bytes, p.place_in_file(&w.piece).wrapping_add(at), &mut w.regions);
                if w.regions.is_empty() {
                    let copy = |from: usize, to: &mut [u8]| {
                        let mut room = Buffer::new();
                        let offset = w.piece.offset + from as u64;
                        to.copy_from_slice(unsafe { p.live.view(p.raw, offset, to.len(), &mut room) });
                    };
                    let size = w.piece.size as usize;
                    w.shape = Pieces::guess_shape(size, at as usize, bytes, &copy, self.arenas, false);
                }
            });
            Ok(())
        })?;
        let total: u64 = works.iter().map(|w| u64::from(w.piece.size)).sum();
        let most_sorted = (total / 64).clamp(step, self.manner.table.max(step));
        let strong = self.manner.strong;
        // What follows each other and is of the same kind shares blocks.
        let arrange = |parties: &[Party], works: &mut [Work], belongs: &dyn Fn(&Party) -> bool| {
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
                for w in &mut works[x.first..x.last] {
                    w.percent = x.percent;
                    plan.works.add(core::mem::take(w));
                }
            }
            close(&mut plan, way, lane, &mut first);
            plan
        };
        let early = certain.is_some();
        let mut certain = certain;
        let mut hand_over = |parties: &[Party], works: &mut [Work]| match &mut certain {
            Some(certain) => certain(arrange(parties, works, &|x| !x.asked)),
            None => Ok(()),
        };
        let least = if self.manner.table != 0 { M } else { NEVER };
        let parties = p.decide(
            survey,
            &mut works,
            |w, room| unsafe { sample(p, w, place(w), room) },
            TRIAL,
            least,
            (lz::Effort::Quick, 4 << 20),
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
        Ok((arrange(&parties, &mut works, &|x| (x.asked || !early) && !apart(x)), scattered))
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
        let left = self.to_begin.fetch_sub(tasks, Ordering::AcqRel) - tasks;
        let Some(nearly_done) = self.nearly_done else { return };
        if left <= 2 * self.p.job.pool.size() as i64 && !self.told.swap(true, Ordering::AcqRel) {
            nearly_done();
        }
    }
    fn make(&self, t: &Task, place: usize, own: Own, slot: Slot) -> Res {
        self.begin(1);
        self.p.job.check()?;
        let (payload, codec) = {
            let arena = self.arenas.take();
            let _use = unsafe { arena.enter() };
            match t.way {
                Way::Sorted => (Payload::Own(self.sort(t, own)?), Codec::Sorted),
                Way::Strong => (Payload::Own(self.matches(t, own)), Codec::Lz),
                Way::Quick => (Payload::Own(self.matches(t, own)), Codec::Quick),
                Way::Samples => (Payload::Own(self.predict(&mut own[0])?), Codec::Samples),
                Way::Stored => (self.store_as_it_is(t, own), Codec::Stored),
            }
        };
        let pieces: Vec<Piece> = heap::gather(own.iter().map(|w| w.piece));
        let block = Pieces::finish(codec, t.lane, pieces, payload.bytes());
        self.p.job.done(t.size);
        self.p.sequence.put(slot, place, block, payload)
    }

    // Memory is taken and given back like plates from a pile, so that every step works on what the one before has left in
    // the cache.

    fn sort(&self, t: &Task, own: Own) -> Res<Buffer<u8>> {
        let room: usize = own.iter().map(|w| lzp::bound(w.piece.size as usize)).sum();
        let mut plain = Buffer::<u8>::with_size(room + SLACK);
        let n = self.prepare_to_sort(t, own, &mut plain);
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
    /// Puts the pieces one behind the other, with words replaced and repeats taken out. Returns the size.
    fn prepare_to_sort(&self, t: &Task, own: Own, to: &mut [u8]) -> usize {
        let (mut raw, mut tokens) = (Buffer::new(), Buffer::<u8>::new());
        let mut repeats = lzp::Workspace::default();
        let mut done = 0;
        for w in &mut *own {
            let mut now = self.open(w, &mut raw);
            let mut narrow = Buffer::new();
            if t.lane == Lane::Table {
                // what precedes a value says more about it than what follows
                tokens.resize(now.len());
                for (to, from) in tokens.iter_mut().zip(now.iter().rev()) {
                    *to = *from;
                }
                tokens.clear_slack();
                now = &tokens;
                w.piece.transform |= REVERSED;
            } else {
                now = Self::narrowed(w, now, &mut narrow);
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
            let (at, space) = (to[done..].as_mut_ptr(), &mut repeats);
            let mut size = unsafe { lzp::encode(now.as_ptr(), now.len(), lzp::LZP_SHORTEST, at, space, true) };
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
        let mut sides = ByteWriter::new();
        let n = self.prepare_to_match(t, own, &mut plain, &mut sides);
        plain[n..n + SLACK].fill(0);
        let _span = trace::span("matches");
        let strong = t.way == Way::Strong;
        let bound = if strong { lz::bound(n) } else { quick::bound(n) };
        let mut coded = Buffer::<u8>::with_size(bound + SLACK);
        let (from, to) = (plain.ptr(), coded.mut_ptr());
        let packed = unsafe {
            if strong {
                lz::encode(from, 0, n, &[], lz::Effort::Quick, to, &mut lz::Workspace::default())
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
                if !w.regions.is_empty() {
                    let _span = trace::span("filter");
                    let _lasting = outside(); // others will use it after this task
                    let filter = &mut *self.filters.take();
                    unsafe { filter.encoder.encode(now, &w.regions, &mut filter.main, &mut filter.side) };
                    size = filter.main.len(); // never more than the data was
                    to[..size].copy_from_slice(&filter.main);
                    w.piece.transform = CODE;
                    there = true;
                    sides.sized(&filter.side);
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

    fn predict(&self, w: &mut Work) -> Res<Buffer<u8>> {
        let mut raw = Buffer::new();
        let bytes = self.open(w, &mut raw);
        let _span = trace::span("samples");
        // The sample was taken somewhere in the middle: where the first number begins shows here. What the pieces have agreed
        // on stays.
        let mut shape = w.shape.unwrap();
        if let Some(known) = self.p.shape_of(&w.piece) {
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
        w.owner = None;
        w.piece.coded = w.piece.size;
        payload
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
        let works = Apart::new(&mut plan.works);
        self.p.job.pool.each_apart(blocks + leaves.len(), priority, |i| {
            if let Some(&leaf) = leaves.get(i) {
                self.hash(leaf);
                return Ok(());
            }
            let i = i - leaves.len();
            let t = &plan.tasks[i];
            // every piece belongs to one block
            let own = unsafe { works.part(t.first, t.last - t.first) };
            self.make(t, plan.places[i], own, slot)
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
        // What had to be tried first goes before the rest, because it is worked on before the rest as well.
        const TRIED: Slot = Slot::Table;
        const CERTAIN: Slot = Slot::Code;
        const SCATTERED: Slot = Slot::Stored;
        for slot in Slot::ALL {
            if !matches!(slot, Slot::Dictionary | Slot::Text | TRIED | CERTAIN | SCATTERED)
                && (slot != Slot::MatchedText || !little)
            {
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
        let mut blocks = text.tasks.len();
        let gap = text.tasks.is_empty();
        std::thread::scope(|scope| {
            // Text takes longest, so it goes before everything else as soon as its words are known.
            let kept = owner.clone();
            let texts = Aside::new(scope, move || {
                let found = dictionary.get()?;
                let words = self.words.get_or_init(|| found);
                std::thread::scope(|scope| {
                    let other = Aside::new(scope, || put_dictionary(words, p.sequence))?;
                    let done = if little {
                        self.make_little_text(text.works, words, kept)
                    } else {
                        self.carry_out(text, Slot::Text, Priority::High, kept, &[])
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
                self.filters.expect(plan.tasks.len());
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
            self.filters.expect(others.tasks.len());
            // blocks of little text take longer than all others
            let priority = if gap && !little { Priority::High } else { Priority::Normal };
            for w in &mut scattered {
                w.owner = Some(owner.clone());
            }
            let streams = match scattered.is_empty() {
                true => p.sequence.expect(SCATTERED, 0).map(|()| None)?,
                false => Some(Aside::new(scope, || encode_scattered(p, scattered, SCATTERED, &|w| self.bring(w)))?),
            };
            let rest = self.carry_out(others, TRIED, priority, owner, &leaves);
            let early = early.map_or(Ok(()), Aside::get);
            let streams = streams.map_or(Ok(()), Aside::get);
            texts.get().and(early).and(streams).and(rest)
        })
    }
    fn make_little_text(&self, mut works: Vec<Work>, words: &Dictionary, owner: Arc<Owner>) -> Res {
        for w in &mut works {
            w.owner = Some(owner.clone());
        }
        drop(owner);
        encode_little_text(self.p, works, words, &|w| self.bring(w))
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
