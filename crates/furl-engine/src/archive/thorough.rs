//! The thorough way to pack a group: lanes for text, tables, programs, numbers and the rest run side by side, and each is a
//! chain of steps in which all threads take part.
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::classify::{CELL, Look, Survey, TrialSpace, try_text};
use super::direct::encode_dense;
use super::group::{Count, Job, OneOf, Owner, RawBytes};
use super::index::{Block, Codec, Lane, NARROW, Piece, REPEATS, REVERSED, Repeat, WITH_SIDE, WORDS};
use super::photos::{Photo, size_of_parts};
use super::pieces::*;
use super::repeats::SHORT;
use crate::Level;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Lease, Stock, outside};
use crate::base::pool::{Priority, SomeFree, lock};
use crate::base::{Apart, Buffer, Res, SLACK, trace};
use crate::codec::text::words::Dictionary;
use crate::codec::text::{lzp, wide};
use crate::codec::{bwt, columns, foretell, jpeg, lz, mix, runs, samples, weighed};

// How text is divided between sorting and LZ. A sample does not show what a block of several megabytes does for sorting,
// nor what LZ finds farther away. In prose the first counts more, elsewhere the second.
const LZ_HANDICAP: f32 = 0.93;
const LZ_HANDICAP_IN_PROSE: f32 = 1.07;
/// Samples show less of what sorting makes of a large block than of what mixing does. The more text there is, the more that counts.
const MIX_HANDICAP: f32 = 1.05;
const MIX_HANDICAP_ALONE: f32 = 1.03;
/// What foretelling a program has to save at least against LZ, in percent. It takes many times as long.
const LEAST_GAIN: usize = 1;
/// What is left of sorted text if somebody takes the time to weigh behind that.
const WEIGHED: f32 = 0.98;
/// Text is only packed a third time if no more than that is left of the shorter one of the first two.
const WORTH_IT: f32 = 0.995;
/// Two ways are close if neither of them takes so many times as much as the other.
const CLOSE: f32 = 1.04;

const M: usize = 1 << 20;
struct Tuning {
    // Symbols that are sorted together.
    text_block: usize,
    table_block: usize,
    /// Text is transformed in pieces of this size.
    text_piece: usize,
    /// Programs are filtered in pieces of this size ...
    code_piece: usize,
    // ... and coded in blocks of about this size, the smaller the less there is.
    least_lz_block: usize,
    lz_block: usize,
    /// How often every thread of a large processor gets one of them, if there is not much.
    rounds: usize,
    /// Symbols coded in one go, at least; twice as many at most.
    sorted_part: usize,
    // Shortest repeats taken out before sorting.
    text_repeat: u32,
    table_repeat: u32,
    /// Of the blocks for LZ, and how thoroughly the whole stream of them is searched for repeats that are far apart.
    search: lz::Effort,
    index: lz::Effort,
    /// If there is little in all, LZ goes through each block twice.
    twice: bool,
    /// So many neighbouring bytes of a kind that is neither text nor table are coded in the same way.
    together: u64,
    /// Up to this much binary data is divided into small parts to find the best way for each. For more, this takes time and gains nothing.
    few: u64,
    /// How much of a piece of text is tried in different ways, and from how many places that comes. If it is one, that is the middle. If two ways are close to each other
    /// then, so much is tried once more.
    text_trial: usize,
    trial_parts: usize,
    close_trial: usize,
    /// Whether there is time to foretell text by many contexts, and programs bit by bit, and to weigh opinions behind the sort.
    mixes: bool,
    /// Pieces have words and phrases in common, which is only saved when they go the same way. So changing the way costs something, in bytes.
    change_of_way: f32,
}
const MAXIMUM: Tuning = Tuning {
    text_block: 16 * M,
    table_block: 16 * M,
    text_piece: 2 * M,
    code_piece: M,
    least_lz_block: 2 * M,
    lz_block: 4 * M,
    rounds: 1,
    sorted_part: M,
    text_repeat: 192,
    table_repeat: 64,
    search: lz::Effort::Thorough,
    index: lz::Effort::Thorough,
    twice: true,
    together: 4 * M as u64,
    few: 16 * M as u64,
    text_trial: M / 8,
    trial_parts: 16,
    close_trial: M / 2,
    mixes: false,
    change_of_way: 35_000.0,
};
/// It takes a multiple of the time to foretell what comes next with many contexts, for whoever unpacks it as well. Little is left for LZ then, so its search
/// over the whole stream need not be the closest. And that way is so far ahead for most text that half a sample shows it.
const ULTRA: Tuning = Tuning { mixes: true, index: lz::Effort::Normal, ..MAXIMUM };
/// For the standard level, when time is not what counts most.
const STANDARD: Tuning = Tuning {
    text_block: 8 * M,
    table_block: 2 * M,
    text_piece: M,
    code_piece: M,
    least_lz_block: M,
    lz_block: 2 * M,
    rounds: 2,
    sorted_part: M / 2,
    text_repeat: 192,
    table_repeat: 64,
    search: lz::Effort::Normal,
    index: lz::Effort::Normal,
    twice: false,
    together: 4 * M as u64,
    few: 16 * M as u64,
    text_trial: M / 16,
    trial_parts: 1,
    close_trial: 0,
    mixes: false,
    change_of_way: 25_000.0,
};

/// For values that come again all over the group, if there is nothing else to be found: then a quick search will do.
const SCATTERED: Tuning =
    Tuning { least_lz_block: M / 2, lz_block: M, search: lz::Effort::Fast, index: lz::Effort::Fast, ..STANDARD };
/// For the standard level, if there is so much in many files that it takes several groups. Tar reads one file after the other, so there is more
/// time than for a big file: Furl still is quicker than tar and zstd, and the archive gets a quarter smaller than the direct way makes it.
/// The settings are those that lose least for the time they save.
const MUCH: Tuning =
    Tuning { least_lz_block: M, lz_block: M, index: lz::Effort::Quick, together: 16 * M as u64, few: 0, ..STANDARD };

/// The size of these parts.
const PART: usize = M / 2;
/// So little text goes all ways. For up to 128 KB the shortest one is known no later than a sample would tell which one that may be, and up to this limit nearly as soon.
const LITTLE: u64 = 2 << 20;

/// What becomes of `now`, when a quarter of the data had `less`, if there is 2^(more / 16) times as much of it: the same factor again for
/// every four times as much. Square roots are exact, unlike powers, so that all machines come to the same result.
fn follow_trend(now: f32, less: f32, more: u32) -> f32 {
    let (mut x, mut factor) = (now, now / less);
    for _ in 0..more / 32 {
        x *= factor;
    }
    for bit in (0..5).rev() {
        factor = factor.sqrt();
        if more >> bit & 1 != 0 {
            x *= factor;
        }
    }
    x
}

/// What LZ and mixing are multiplied with to compare them: `all` is the text that there is, `size` what of it is judged. LZ finds more than a sample shows because it sees all of the text.
/// If that is sixteen times as much or more, it gets all of its bonus, and none if there is nothing else.
fn against_mix(all: usize, size: usize) -> (f32, f32) {
    let log = |n: usize| lz::log2_16(n.min(u32::MAX as usize) as u32);
    let more = log(all).saturating_sub(log(size)).min(64) as f32 / 64.0;
    (1.0 - (1.0 - LZ_HANDICAP) * more, MIX_HANDICAP_ALONE + (MIX_HANDICAP - MIX_HANDICAP_ALONE) * more)
}

/// Whether it is open which way a text goes, because another one is close to the best.
fn is_open(&[sorted, matched, mixed, _]: &Prices, look: Look) -> bool {
    let mixed = mixed * MIX_HANDICAP;
    let best = sorted.min(mixed);
    // what LZ is worth depends on where the others go
    let (least, most) = match look {
        Look::Prose => (LZ_HANDICAP_IN_PROSE, LZ_HANDICAP_IN_PROSE),
        _ => (LZ_HANDICAP, 1.0),
    };
    let (least, most) = (matched * least, matched * most);
    let others_are_close = sorted.max(mixed) < best * CLOSE && best < most * CLOSE;
    others_are_close || least < best * CLOSE && best < most * CLOSE
}

/// Brings the bytes of a piece.
type Bring<'a> = &'a (dyn Fn(&mut Work) + Sync);

pub struct Coder<'a> {
    p: &'a Pieces<'a>,
    t: &'static Tuning,
    // Those of the pieces, unless it is still open what becomes of the blocks.
    job: &'a Job<'a>,
    sequence: &'a Sequence<'a>,
    late: &'a Mutex<Vec<Repeat>>,
    /// Whether the group's memory may be overwritten.
    scratch: bool,
    /// For pieces that do not lie in the group's memory.
    bring: Option<Bring<'a>>,
    /// Of the steps of a sorted block that threads share.
    steps: Priority,

    // Working memory, shared by all lanes.
    sort_space: Stock<bwt::Workspace>,
    run_space: Stock<runs::Workspace>,
    weigh_space: Stock<weighed::Workspace>,
    repeat_space: Stock<lzp::Workspace>,
    lz_space: Stock<lz::Workspace>,
    samples_space: Stock<samples::Workspace>,
    buffers: Stock<Buffer<u8>>,
    filters: Stock<Filter>,
}

/// Neighbouring pieces that are sorted together.
#[derive(Default)]
struct SortJob {
    works: core::ops::Range<usize>,
    symbols: usize,
    /// Symbols coded in one go.
    part: usize,
}

/// What becomes of a piece of text.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
enum Way {
    Sorted,
    Matched,
    Mixed,
}
impl Way {
    const ALL: [Way; 3] = [Way::Sorted, Way::Matched, Way::Mixed];
}
/// Where the blocks of each way go.
const SLOTS: [Slot; 3] = [Slot::Text, Slot::MatchedText, Slot::MixedText];
/// What it takes each way, and what it takes sorted if there is no time to weigh behind that.
type Prices = [f32; 4];

/// Text that was packed, while it is still open whether that counts.
#[derive(Default)]
struct Outcome {
    /// Of each way.
    blocks: [Vec<(Block, Payload)>; 3],
    late: Vec<Repeat>,
}
impl Outcome {
    /// What a copy takes in the index, more or less.
    const COPY: u64 = 6;

    fn size(&self) -> u64 {
        let blocks = self.blocks.iter().flatten().map(|(b, _)| u64::from(b.size));
        blocks.sum::<u64>() + Self::COPY * self.late.len() as u64
    }
    /// How much of the blocks each of these pieces takes. They are in the order that they have in the group, and blocks can have parts of them.
    fn shares(&self, works: &[Work]) -> Vec<f32> {
        let mut shares = heap::filled(0f32, works.len());
        for (block, _) in self.blocks.iter().flatten() {
            let whole = block.content().max(1) as f32;
            for piece in &block.pieces {
                let i = works.partition_point(|w| w.piece.offset <= piece.offset) - 1;
                shares[i] += block.size as f32 * (piece.coded as f32 / whole);
            }
        }
        shares
    }
}

#[derive(Default)]
struct Binaries {
    tables: Vec<Work>,
    codes: Vec<Work>,
    samples: Vec<Work>,
    dense: Vec<Work>,
    stored: Vec<Work>,
}

impl<'a> Coder<'a> {
    fn new(p: &'a Pieces<'a>, t: &'static Tuning, scratch: bool, bring: Option<Bring<'a>>) -> Self {
        Self {
            p,
            t,
            job: &p.job,
            sequence: p.sequence,
            late: &p.late,
            scratch,
            bring,
            steps: Priority::Urgent,
            sort_space: Stock::new(),
            run_space: Stock::new(),
            weigh_space: Stock::new(),
            repeat_space: Stock::new(),
            lz_space: Stock::new(),
            samples_space: Stock::new(),
            buffers: Stock::new(),
            filters: Stock::new(),
        }
    }

    fn open(&self, w: &mut Work) {
        if let Some(bring) = self.bring {
            return bring(w);
        }
        let (live, offset, size) = (&self.p.live, w.piece.offset, w.piece.size as usize);
        assert!(w.owner.is_some(), "nobody keeps the group's memory");
        if let Some(at) = live.in_one_piece(offset, size as u64) {
            w.data = Bytes::There(RawBytes::new(unsafe { self.p.raw.ptr().add(at as usize) }, size));
        } else {
            let mut own = Buffer::new();
            unsafe { live.view(self.p.raw, offset, size, &mut own) };
            w.has(own, 0..size);
        }
    }
    /// A new version of a piece, no longer than the current one: right there if possible.
    fn replace(&self, w: &mut Work, with: &[u8]) {
        debug_assert!(with.len() <= w.data().len());
        match &mut w.data {
            Bytes::Own(own, part) => {
                part.end = part.start + with.len();
                own[part.clone()].copy_from_slice(with);
            }
            Bytes::There(raw) if self.scratch => {
                // every byte belongs to one piece
                unsafe { core::ptr::copy_nonoverlapping(with.as_ptr(), raw.ptr().cast_mut(), with.len()) };
                *raw = RawBytes::new(raw.ptr(), with.len());
            }
            _ => w.has(Buffer::copy_of(with), 0..with.len()),
        }
    }
    /// Last byte first.
    fn reverse(&self, w: &mut Work) {
        match &mut w.data {
            Bytes::Own(own, part) => own[part.clone()].reverse(),
            Bytes::There(raw) if self.scratch => {
                unsafe { core::slice::from_raw_parts_mut(raw.ptr().cast_mut(), raw.len()) }.reverse();
            }
            _ => {
                let mut own = Buffer::copy_of(w.data());
                own.reverse();
                let size = own.len();
                w.has(own, 0..size);
            }
        }
        w.piece.transform |= REVERSED;
    }

    /// Text in UTF-16 becomes UTF-8.
    fn make_narrow(&self, w: &mut Work) {
        if !w.wide {
            return;
        }
        let _span = trace::span("narrow");
        let mut letters = self.buffers.take();
        letters.resize(wide::narrow_bound(w.data().len()) + SLACK);
        let size = unsafe { wide::narrow(w.data(), letters.mut_ptr(), &mut Vec::new()) };
        if size != 0 {
            self.replace(w, &letters[..size]);
            w.piece.transform |= NARROW;
            w.piece.narrow = size as u32;
        }
    }

    // ---- sorted blocks

    /// Makes pieces ready to be sorted: tables are turned around, long repeats are taken out.
    fn prepare_to_sort(&self, works: &mut [Work], lane: Lane) -> Res {
        self.repeat_space.expect(works.len());
        self.buffers.expect(works.len());
        let shortest = if lane == Lane::Table { self.t.table_repeat } else { self.t.text_repeat };
        self.job.pool.each_of(works, Priority::Urgent, |_, w| {
            self.job.check()?;
            let _span = trace::span("repeats");
            if lane == Lane::Table {
                // what precedes a value says more about it than what follows
                self.reverse(w);
            }
            let (data, size) = (w.data().as_ptr(), w.data().len());
            let mut rest = self.buffers.take();
            rest.resize(lzp::bound(size) + SLACK);
            let space = &mut self.repeat_space.take();
            let coded = unsafe { lzp::encode(data, size, shortest, rest.mut_ptr(), space, false) };
            if coded + coded / 256 < size {
                self.replace(w, &rest[..coded]);
                w.piece.transform |= REPEATS;
            }
            w.piece.coded = w.data().len() as u32;
            Ok(())
        })
    }

    /// Fills blocks with neighbouring pieces so that all come out about equally big.
    fn pack(works: &[Work], block: usize, least_part: usize) -> Vec<SortJob> {
        let total: usize = works.iter().map(|w| w.data().len()).sum();
        let count = ((total + block * 3 / 4) / block).max(total.div_ceil(bwt::MAX_BLOCK));
        // small amounts are cut finer, or a single thread would have to do all of it, in both directions
        let part = (total / 32).clamp(least_part, 2 * least_part);
        let mut jobs: Vec<SortJob> = Vec::new();
        let mut done = 0;
        for (i, w) in works.iter().enumerate() {
            let n = w.data().len();
            let target = (done + n / 2) * count / total.max(1);
            if jobs.is_empty()
                || (jobs.len() <= target && jobs.len() < count)
                || jobs.last().is_some_and(|j| j.symbols + n > bwt::MAX_BLOCK)
            {
                jobs.add(SortJob { works: i..i, symbols: 0, part });
            }
            let job = jobs.last_mut().unwrap();
            job.works.end = i + 1;
            job.symbols += n;
            done += n;
        }
        jobs
    }

    fn sort_and_code(&self, s: &SortJob, works: &mut [Work], lane: Lane, helpers: usize) -> Res<(Block, Buffer<u8>)> {
        self.job.check()?;
        let mut text = self.buffers.take();
        text.resize(s.symbols + SLACK);
        let mut pieces = heap::list(works.len());
        let (mut bytes, mut n) = (0, 0);
        {
            let _span = trace::span("join");
            for w in works {
                let data = w.data();
                text[n..n + data.len()].copy_from_slice(data);
                n += data.len();
                bytes += u64::from(w.piece.size);
                pieces.add(w.piece);
                w.release();
            }
        }
        text[n..].fill(0);
        let (codec, payload) = self.sort_text(&text, lane, s.part, helpers)?;
        let block = Pieces::finish(codec, lane, pieces, &payload);
        self.job.done(bytes);
        Ok((block, payload))
    }
    /// The same for a whole block that is ready to be sorted, with `SLACK` zeros behind it. `at_once`: symbols coded in one go.
    pub fn sort_text(&self, text: &[u8], lane: Lane, at_once: usize, helpers: usize) -> Res<(Codec, Buffer<u8>)> {
        let (job, n) = (self.job, text.len() - SLACK);
        let mut sorted = self.buffers.take();
        sorted.resize(n + SLACK);
        let mut starts = [0; bwt::MAX_LANES];
        let starts = &mut starts[..lanes_for(n)];
        job.check()?;
        {
            let mut space = self.sort_space.take();
            let (from, to) = (text.as_ptr(), sorted.mut_ptr());
            if helpers < 2 || n < 256 << 10 {
                let _span = trace::span("sort");
                unsafe { bwt::forward(from, n, to, starts, &mut space) };
            } else {
                let sort = unsafe { bwt::ForwardJob::new(from, n, to, starts, &mut space, helpers) };
                job.pool.each(helpers, self.steps, |_| {
                    job.check()?;
                    let _span = trace::span("sort");
                    sort.work();
                    Ok(())
                })?;
                sort.finish();
            }
        }
        let symbols = &sorted[..n];
        let parts = ((n + at_once / 2) / at_once).max(1);
        // with the quick coder, and at the highest level with the one that weighs as well
        let mut coded: Vec<[Buffer<u8>; 2]> = Vec::new();
        coded.resize_with(parts, Default::default);
        self.run_space.expect(parts);
        self.weigh_space.expect(if self.t.mixes { parts } else { 0 });
        job.pool.each_of(&mut coded, self.steps, |k, [quick, weighed]| {
            job.check()?;
            // the workspaces go on to others, also if this one works in an arena
            let _lasting = outside();
            let part = &symbols[part_begin(n, k, parts)..part_begin(n, k + 1, parts)];
            {
                let _span = trace::span("runs");
                let mut space = self.run_space.take();
                quick.resize(runs::bound(part.len()));
                // each part may read a little past its end, which is the next part or slack
                let size = unsafe { runs::encode(part.as_ptr(), part.len(), quick.mut_ptr(), &mut space) };
                quick.resize(if size < part.len() { size } else { 0 }); // empty: goes out as it is
            }
            if self.t.mixes {
                let _span = trace::span("weigh");
                let mut space = self.weigh_space.take();
                weighed.resize(part.len());
                let size = unsafe { weighed::encode(part.as_ptr(), part.len(), weighed.mut_ptr(), &mut space) };
                weighed.resize(size);
            }
            Ok(())
        })?;
        let spans = |way: usize| -> Vec<&[u8]> { heap::gather(coded.iter().map(|c| &c[way][..])) };
        let size = |spans: &[&[u8]]| -> usize {
            let of = |(k, s): (usize, &&[u8])| {
                if s.is_empty() { part_begin(n, k + 1, parts) - part_begin(n, k, parts) } else { s.len() }
            };
            spans.iter().enumerate().map(of).sum()
        };
        if capture::wanted() {
            record_sorting(lane, &text[..n], symbols, &spans(0));
        }
        let (mut codec, mut best) = (Codec::Sorted, spans(0));
        // tiny blocks end before weights have learned anything
        if self.t.mixes && size(&spans(1)) < size(&best) {
            (codec, best) = (Codec::Weighed, spans(1));
        }
        let payload = sorted_payload(symbols, starts, &best);
        Ok((codec, payload))
    }

    fn sort_all(&self, mut works: Vec<Work>, lane: Lane) -> Res {
        let (job, sequence) = (self.job, self.sequence);
        let slot = if lane == Lane::Table { Slot::Table } else { Slot::Text };
        if works.is_empty() {
            return sequence.expect(slot, 0);
        }
        self.prepare_to_sort(&mut works, lane)?;
        let block = if lane == Lane::Table { self.t.table_block } else { self.t.text_block };
        let jobs = Self::pack(&works, block, self.t.sorted_part);
        let mut order: Vec<usize> = heap::gather(0..jobs.len());
        order.sort_by_key(|&i| core::cmp::Reverse(jobs[i].symbols));
        // A few threads for every block and fewer blocks at a time: less memory, which costs as much as the sorting.
        let threads = job.pool.size();
        let teams = (threads / 4).clamp(1, jobs.len());
        let helpers = (threads / teams).clamp(1, 8);
        self.sort_space.expect(jobs.len());
        self.buffers.expect(2 * jobs.len());
        sequence.expect(slot, jobs.len())?;
        let next = AtomicUsize::new(0);
        let works = Apart::new(&mut works);
        job.pool.each(teams, Priority::High, |_| {
            while let Some(&i) = order.get(next.fetch_add(1, Ordering::Relaxed)) {
                let s = &jobs[i];
                // every piece belongs to one block
                let own = unsafe { works.part(s.works.start, s.works.len()) };
                let (block, payload) = self.sort_and_code(s, own, lane, helpers)?;
                sequence.put(slot, i, block, Payload::Own(payload))?;
            }
            Ok(())
        })
    }

    // ---- text

    /// Which way the pieces go: the cheapest one through all of them.
    fn choose_ways(prices: &[Prices], change: f32) -> Vec<Way> {
        // the lowest total up to here for all ways, and which way the piece before went then
        let mut totals = [0f32; 3];
        let mut before = heap::list(prices.len());
        for p in prices {
            // whoever is on a way stays there if nothing is gained by leaving it
            let from = Way::ALL.map(|to| {
                let with = |x: Way| totals[x as usize] + if x == to { 0.0 } else { change };
                Way::ALL.into_iter().fold(to, |best, x| if with(x) < with(best) { x } else { best })
            });
            totals = Way::ALL.map(|to| {
                let x = from[to as usize];
                totals[x as usize] + if x == to { 0.0 } else { change } + p[to as usize]
            });
            before.add(from);
        }
        let mut ways = heap::filled(Way::Sorted, prices.len());
        let mut way = Way::ALL
            .into_iter()
            .fold(Way::Sorted, |best, x| if totals[x as usize] < totals[best as usize] { x } else { best });
        for (to, before) in ways.iter_mut().zip(before).rev() {
            *to = way;
            way = before[way as usize];
        }
        ways
    }

    /// Judges by samples of the piece. Both ways make more of more data, but not to the same degree. Where that leads to shows
    /// when a quarter as much is tried as well: for some data a small sample makes both look alike, and yet sorting is ahead
    /// by a third in the end.
    fn guess(&self, w: &Work, arenas: &Stock<Arena>) -> Prices {
        let (data, parts) = (w.data(), self.t.trial_parts);
        let arena = arenas.take();
        let _use = unsafe { arena.enter() };
        let mut space = TrialSpace::default();
        let mut per_byte = |size| try_text(data, size, parts, self.t.search, self.t.mixes, &mut space);
        // `less`: what a quarter of that takes
        let mut guess = |trial: usize, less: Option<Prices>| {
            let price = per_byte(trial);
            // Samples from everywhere tell about the whole piece, and one from the middle about its surroundings.
            let more = match parts {
                1 if trial * 2 < data.len() => 32,
                1 => 0,
                _ => lz::log2_16(data.len() as u32).saturating_sub(lz::log2_16(trial as u32)),
            };
            if more == 0 {
                return (price, price);
            }
            let less = less.unwrap_or_else(|| per_byte(trial / 4));
            (price, [0, 1, 2, 3].map(|k| follow_trend(price[k], less[k], more)))
        };
        let (few, mut price) = guess(self.t.text_trial, None);
        if self.t.close_trial > self.t.text_trial && is_open(&price, w.look) {
            let less = Some(few).filter(|_| self.t.close_trial == 4 * self.t.text_trial);
            price = guess(self.t.close_trial, less).1;
        }
        price.map(|x| x * data.len() as f32)
    }
    /// Which way all pieces go, after samples of them have been tried. `has_time`: to weigh behind the sort, and to foretell.
    fn judge(&self, works: &[Work], prices: &[Prices], has_time: bool) -> Vec<Way> {
        let all: usize = works.iter().map(|w| w.data().len()).sum();
        let judge = |mixes: bool, far: bool| {
            let prices: Vec<Prices> =
                heap::gather(works.iter().zip(prices).map(|(w, &[sorted, matched, mixed, unweighed])| {
                    let (far_away, mix_handicap) = against_mix(all, w.data().len());
                    let handicap = match w.look {
                        Look::Prose => LZ_HANDICAP_IN_PROSE,
                        _ if far && mixes => far_away,
                        _ if far => LZ_HANDICAP,
                        _ => 1.0,
                    };
                    let sorted = if has_time { sorted } else { unweighed };
                    [sorted, matched * handicap, if mixes { mixed * mix_handicap } else { f32::INFINITY }, unweighed]
                }));
            Self::choose_ways(&prices, self.t.change_of_way)
        };
        let size = |ways: &[Way], way: Way| -> usize {
            works.iter().zip(ways).filter(|(_, x)| **x == way).map(|(w, _)| w.data().len()).sum()
        };
        if has_time {
            let mut ways = judge(true, true);
            // LZ finds more than a sample shows because it sees all of the text. Not if most of that goes elsewhere.
            if size(&ways, Way::Mixed) > size(&ways, Way::Matched) {
                ways = judge(true, false);
            }
            if ways.contains(&Way::Mixed) {
                return ways;
            }
        }
        judge(false, true)
    }

    /// Whether anybody needs the dictionary now.
    fn text_lane(&self, mut works: Vec<Work>, words: &Dictionary, some_free: Option<SomeFree>) -> Res<bool> {
        // Replace the words, then see on a sample what sorting and LZ make of the piece. Sorting is best for prose and
        // markup; LZ for data tables, generated files and code that keeps repeating its neighbours. Many contexts are ahead of
        // both wherever there is a structure, if there is time for that.
        let is_little = works.iter().map(|w| u64::from(w.piece.size)).sum::<u64>() <= LITTLE;
        let mut prices = heap::filled(Prices::default(), works.len());
        // little text as it was before its words were replaced
        let mut before: Vec<Option<Buffer<u8>>> = heap::gather(works.iter().map(|_| None));
        let before_of = Apart::new(&mut before);
        self.buffers.expect(works.len());
        let arenas = Stock::new();
        arenas.expect(works.len());
        let pieces = Apart::new(&mut works);
        self.job.pool.each_of(&mut prices, Priority::Urgent, |i, price| {
            self.job.check()?;
            let w = unsafe { pieces.at(i) };
            self.open(w);
            self.make_narrow(w);
            if !words.is_empty() {
                let _span = trace::span("words");
                let mut tokens = self.buffers.take();
                let data = w.data();
                tokens.resize(Dictionary::bound(data.len()) + SLACK);
                let n = unsafe { words.encode(data, w.separators, tokens.mut_ptr()) };
                if n < data.len() {
                    if is_little {
                        *unsafe { before_of.at(i) } = Some(Buffer::copy_of(data));
                    }
                    self.replace(w, &tokens[..n]);
                    w.piece.transform |= WORDS;
                }
            }
            if !is_little {
                let _span = trace::span("trial");
                *price = self.guess(w, &arenas);
            }
            Ok(())
        })?;
        if is_little {
            drop(some_free);
            return self.all_ways(&works, &before, words);
        }
        let ways = self.judge(&works, &prices, self.t.mixes);
        if self.t.mixes {
            drop(some_free);
            self.settle(&works, ways, self.judge(&works, &prices, false), words)?;
            return Ok(true);
        }
        let mut parts = Way::ALL.map(|_| Vec::new());
        for (w, way) in works.into_iter().zip(ways) {
            parts[way as usize].add(w);
        }
        self.each_its_way(parts, words, some_free)?;
        Ok(true)
    }
    /// `parts`: what is sorted, what goes to LZ, and what is foretold.
    fn each_its_way(&self, parts: [Vec<Work>; 3], words: &Dictionary, some_free: Option<SomeFree>) -> Res {
        let [sorted, matched, mixed] = parts;
        std::thread::scope(|scope| {
            let matched = Aside::new(scope, || self.lz_stream(matched, Lane::Text, Slot::MatchedText, some_free))?;
            let mixed = Aside::new(scope, || self.mix_all(mixed, words))?;
            self.sort_all(sorted, Lane::Text).and(matched.get()).and(mixed.get())
        })
    }

    /// Packs text in these ways, without anything of that getting to the archive or to others. Nothing changes the text itself, so nobody needs a copy: `works` keeps it until all are done.
    /// `done`: where to count how far that is.
    fn in_these_ways(
        &self, t: &'static Tuning, works: &[Work], ways: &[Way], words: &Dictionary, done: &dyn Count,
    ) -> Res<Outcome> {
        let kept = Owner::new(|| ());
        let parts = Way::ALL.map(|way| -> Vec<Work> {
            let its_own = works.iter().zip(ways).filter(|(_, x)| **x == way);
            heap::gather(its_own.map(|(w, _)| Work {
                piece: w.piece,
                look: w.look,
                separators: w.separators,
                percent: w.percent,
                data: Bytes::There(RawBytes::new(w.data().as_ptr(), w.data().len())),
                owner: Some(kept.clone()),
                ..Work::default()
            }))
        });
        let (late, job) = (Mutex::default(), Job { bytes_done: done, ..*self.job });
        // it holds up all blocks, because nobody tells how many the first slot has
        let sequence = Sequence::new(&|_, _, _| Ok(()), job.pool, Slot::ALL);
        let coder = Coder { job: &job, sequence: &sequence, late: &late, ..Coder::new(self.p, t, false, None) };
        coder.each_its_way(parts, words, None)?;
        let late = core::mem::take(&mut *lock(&late));
        Ok(Outcome { blocks: SLOTS.map(|slot| sequence.held_up(slot)), late })
    }
    /// That is what counts.
    fn deliver(&self, outcome: Outcome) -> Res {
        lock(self.late).add_all(&outcome.late);
        for (slot, blocks) in SLOTS.into_iter().zip(outcome.blocks) {
            self.sequence.expect(slot, blocks.len())?;
            for (k, (block, payload)) in blocks.into_iter().enumerate() {
                self.sequence.put(slot, k, block, payload)?;
            }
        }
        Ok(())
    }

    /// Samples say little about large blocks. Prose of many megabytes gets smaller if it is sorted, 16 MB at a time, than if 4 MB of it are foretold, and in every sample it is the other way round. Elsewhere the same comes again
    /// far away. So where time does not count, all of the text is packed as the level below does it, too. After that it is known what each piece really costs both ways, and if that promises enough, all of it is packed once more with the better one for each.
    /// What is really the shortest counts, so nobody gets a larger archive for having waited longer.
    /// `ways`: what samples say if there is time for everything, `below`: what they say at the level below.
    fn settle(&self, works: &[Work], ways: Vec<Way>, below: Vec<Way>, words: &Dictionary) -> Res {
        let all = works.iter().map(|w| u64::from(w.piece.size)).sum();
        let [half, quarter, rest] = [2, 4, 4].map(|of| OneOf::new(self.job.bytes_done, of));
        // One after the other: each of them keeps all threads busy, and together they are no sooner done, but take more memory.
        let first = self.in_these_ways(self.t, works, &ways, words, &half)?;
        let usual = self.in_these_ways(&MAXIMUM, works, &below, words, &quarter)?;
        let mut costs = heap::filled([f32::INFINITY; 4], works.len());
        for (outcome, ways, sorted) in [(&first, &ways, 1.0), (&usual, &below, WEIGHED)] {
            for ((cost, share), way) in costs.iter_mut().zip(outcome.shares(works)).zip(ways) {
                let share = share * if *way == Way::Sorted { sorted } else { 1.0 };
                cost[*way as usize] = cost[*way as usize].min(share);
            }
        }
        let best = Self::choose_ways(&costs, self.t.change_of_way);
        let promised: f32 = costs.iter().zip(&best).map(|(cost, way)| cost[*way as usize]).sum();
        let (mut shortest, longer) = if first.size() < usual.size() { (first, usual) } else { (usual, first) };
        drop(longer);
        if promised < shortest.size() as f32 * WORTH_IT {
            let last = self.in_these_ways(self.t, works, &best, words, &rest)?;
            if last.size() < shortest.size() {
                shortest = last;
            }
        } else {
            rest.add(all);
        }
        self.job.done(all - all / 2 - all / 4 * 2);
        self.deliver(shortest)
    }

    /// Packs text in all ways, one beside the other. The shortest one counts. `before`: what it was like with its words. Tables of numbers and the like have hardly any words that come
    /// again, and what LZ finds in them gets shorter by them, so there is one more way for these. The result tells whether the dictionary is needed.
    fn all_ways(&self, works: &[Work], before: &[Option<Buffer<u8>>], words: &Dictionary) -> Res<bool> {
        let nowhere = AtomicU64::new(0);
        let pack_these = |works: &[Work], way: Way| {
            self.in_these_ways(self.t, works, &heap::filled(way, works.len()), words, &nowhere)
        };
        let pack = |way: Way| pack_these(works, way);
        let kept = Owner::new(|| ());
        let with_words: Vec<Work> = heap::gather(works.iter().zip(before).map(|(w, before)| {
            let mut piece = w.piece;
            let data = before.as_ref().map_or(w.data(), |b| &b[..]);
            if before.is_some() {
                piece.transform &= !WORDS;
            }
            let data = Bytes::There(RawBytes::new(data.as_ptr(), data.len()));
            Work { piece, look: w.look, percent: w.percent, data, owner: Some(kept.clone()), ..Work::default() }
        }));
        let some_replaced = before.iter().any(Option::is_some);
        // Where words make a text much shorter, LZ does better with them, and nobody has to wait for one more way.
        let size_of = |works: &[Work]| works.iter().map(|w| w.data().len()).sum::<usize>();
        let tries_before = some_replaced && size_of(works) * 10 >= size_of(&with_words) * 8;
        let ways = std::thread::scope(|scope| -> Res<_> {
            let sorted = Aside::new(scope, || pack(Way::Sorted))?;
            let mixed = Aside::new(scope, || self.t.mixes.then(|| pack(Way::Mixed)).transpose())?;
            let as_it_was =
                Aside::new(scope, || tries_before.then(|| pack_these(&with_words, Way::Matched)).transpose())?;
            let matched = pack(Way::Matched);
            let (sorted, mixed, as_it_was) = (sorted.get(), mixed.get(), as_it_was.get());
            // the first one is unpacked soonest, in case that two are equally short
            Ok([as_it_was?, Some(matched?), Some(sorted?), mixed?])
        })?;
        self.job.done(works.iter().map(|w| u64::from(w.piece.size)).sum());
        let shortest = ways.into_iter().enumerate().filter_map(|(i, x)| Some((i, x?))).min_by_key(|(_, x)| x.size());
        match shortest {
            Some((i, shortest)) => self.deliver(shortest).map(|()| some_replaced && i != 0),
            None => unreachable!("there are always two of them"),
        }
    }

    // ---- text that is mixed

    /// Blocks know nothing of each other, and one takes half a second. So all of them should take equally long, in both directions, and be as many as
    /// a large processor has threads, unless there is too little text for that: the more a block has, the less it takes.
    fn mix_all(&self, works: Vec<Work>, words: &Dictionary) -> Res {
        let (job, sequence) = (self.job, self.sequence);
        if works.is_empty() {
            return sequence.expect(Slot::MixedText, 0);
        }
        let (works, first) = self.cut_evenly(works, words)?;
        let (mut works, first) = self.copy_between(works, first, words)?;
        let n = first.len() - 1;
        sequence.expect(Slot::MixedText, n)?;
        let space: Stock<mix::Workspace> = Stock::new();
        space.expect(n);
        self.buffers.expect(2 * n);
        let works = Apart::new(&mut works);
        job.pool.each(n, Priority::High, |b| {
            job.check()?;
            // every piece belongs to one block
            let own = unsafe { works.part(first[b], first[b + 1] - first[b]) };
            let (mut text, mut coded) = (self.buffers.take(), self.buffers.take());
            let size: usize = own.iter().map(|w| w.data().len()).sum();
            text.resize(size);
            let (mut at, mut bytes) = (0, 0);
            for w in &mut *own {
                let n = w.data().len();
                text[at..at + n].copy_from_slice(w.data());
                w.piece.coded = n as u32;
                w.release();
                at += n;
                bytes += u64::from(w.piece.size);
            }
            text.clear_slack();
            coded.resize(size);
            let _span = trace::span("mix");
            let packed = unsafe { mix::encode(text.ptr(), size, coded.mut_ptr(), &mut space.take()) };
            if capture::wanted() {
                capture::put("mix.text", &[if packed == 0 { size } else { packed } as u32], &text);
            }
            let payload = matched_payload(&text, &coded[..packed], &ByteWriter::new());
            let pieces = heap::gather(own.iter().map(|w| w.piece));
            let block = Pieces::finish(Codec::Mixed, Lane::Text, pieces, &payload);
            job.done(bytes);
            sequence.put(Slot::MixedText, b, block, Payload::Own(payload))
        })
    }

    /// Cuts pieces where blocks end that take equally long. Returns them, and the first one of each block, with an end.
    fn cut_evenly(&self, mut works: Vec<Work>, words: &Dictionary) -> Res<(Vec<Work>, Vec<usize>)> {
        const MOST_BLOCKS: u64 = 32;
        /// What a block costs at least: that is 1.5 MB of usual text.
        const LEAST: u64 = 10_000_000;
        /// Where exactly a piece can be cut shows later.
        const ROOM: usize = mix::MAX_BLOCK - (256 << 10);
        let job = self.job;
        // what every piece costs up to each step
        let mut costs: Vec<Vec<u64>> = heap::filled(Vec::new(), works.len());
        let pieces = Apart::new(&mut works);
        job.pool.each_of(&mut costs, Priority::Urgent, |i, costs| {
            job.check()?;
            let _span = trace::span("count");
            *costs = mix::costs(unsafe { pieces.at(i) }.data());
            Ok(())
        })?;
        let total: u64 = costs.iter().filter_map(|c| c.last()).sum();
        let size: usize = works.iter().map(|w| w.data().len()).sum();
        let blocks = (total / LEAST).clamp(1, MOST_BLOCKS).max(size.div_ceil(ROOM) as u64);

        // Goes through all steps and ends a block when it has cost enough, or when no other one has room in it.
        let (mut cuts, mut block): (Vec<Vec<usize>>, _) = (heap::filled(Vec::new(), works.len()), 1);
        let (mut before, mut filled) = (0, 0);
        for (i, w) in works.iter().enumerate() {
            let n = w.data().len();
            // a text that was twice as wide before stays in one piece
            let step = if w.piece.transform & NARROW != 0 { n } else { mix::STEP };
            for from in (0..n).step_by(step) {
                let to = n.min(from + step);
                let cost = costs[i][(to - 1) / mix::STEP];
                let enough = block < blocks && before + cost > total * block / blocks;
                if filled != 0 && (enough || filled + (to - from) > ROOM) {
                    cuts[i].add(from);
                    (block, filled) = (block + 1, 0);
                }
                filled += to - from;
            }
            before += costs[i].last().copied().unwrap_or(0);
        }
        let mut parts: Vec<Vec<Work>> = Vec::new();
        parts.resize_with(works.len(), Vec::new);
        let pieces = Apart::new(&mut works);
        job.pool.each_of(&mut parts, Priority::Urgent, |i, parts| {
            let w = core::mem::take(unsafe { pieces.at(i) });
            if cuts[i].iter().all(|c| *c == 0) {
                parts.add(w);
                return Ok(());
            }
            job.check()?;
            let _span = trace::span("words");
            *parts = self.cut_text(w, &cuts[i], words);
            Ok(())
        })?;
        let (mut out, mut first, mut filled) = (Vec::new(), vec![0], 0);
        for (cuts, parts) in cuts.iter().zip(parts) {
            for (k, w) in parts.into_iter().enumerate() {
                let n = w.data().len();
                if filled != 0 && (k != 0 || cuts.first() == Some(&0) || filled + n > mix::MAX_BLOCK) {
                    first.add(out.len());
                    filled = 0;
                }
                out.add(w);
                filled += n;
            }
        }
        first.add(out.len());
        Ok((out, first))
    }
    /// Takes out what other blocks have as well, as copies.
    fn copy_between(
        &self, mut works: Vec<Work>, first: Vec<usize>, words: &Dictionary,
    ) -> Res<(Vec<Work>, Vec<usize>)> {
        let (p, job) = (self.p, self.job);
        if p.between.is_empty() || first.len() == 2 {
            return Ok((works, first));
        }
        // where all pieces lie in the group, one behind the other, and in which block they are
        let mut places: Vec<(u64, u64, usize)> = heap::list(works.len());
        for (b, x) in first.windows(2).enumerate() {
            places.extend(works[x[0]..x[1]].iter().map(|w| {
                let end = w.piece.offset + u64::from(w.piece.size);
                (p.live.raw_at(w.piece.offset), p.live.raw_at(end - 1) + 1, b)
            }));
        }
        let block_at = |at: u64| {
            let (begin, end, b) = places[places.partition_point(|x| x.0 <= at).checked_sub(1)?];
            (at >= begin && at < end).then_some(b)
        };
        let copied = AtomicU64::new(0);
        job.pool.each_of(&mut works, Priority::Urgent, |i, w| {
            if w.piece.transform & NARROW != 0 {
                return Ok(());
            }
            job.check()?;
            let (begin, end, own) = places[i];
            let (mut copies, mut at) = (Vec::new(), begin);
            let near = &p.between[p.between.partition_point(|c| c.end() <= begin)..];
            for c in near.iter().take_while(|c| c.to < end) {
                let (from, to) = (c.to.max(at), c.end().min(end));
                if from >= to {
                    continue;
                }
                at = to;
                let begin = p.live.live_at(from);
                p.live.each(begin, p.live.live_at(to) - begin, |to, size| {
                    let from = c.from + (to - c.to) as i64;
                    let is_here = |at: i64| block_at(at as u64) == Some(own);
                    if size >= SHORT && !(is_here(from) && is_here(from + size as i64 - 1)) {
                        copies.add(Repeat { to, from, size });
                    }
                });
            }
            if copies.is_empty() {
                return Ok(());
            }
            let _span = trace::span("words");
            let mut plain = self.plain_text(w, words);
            let (mut to, mut from) = (0, 0);
            for c in &copies {
                let gap = (p.live.live_at(c.to) - w.piece.offset) as usize;
                plain.copy_within(from..gap, to);
                to += gap - from;
                from = gap + c.size as usize;
            }
            plain.copy_within(from.., to);
            to += plain.len() - from;
            plain.resize(to);
            plain.clear_slack();
            let offset = w.piece.offset;
            *w = self.with_words(w, offset, &plain, words);
            copied.fetch_add(copies.iter().map(|c| c.size).sum(), Ordering::Relaxed);
            lock(self.late).add_all(&copies);
            Ok(())
        })?;
        job.done(copied.into_inner());
        // nothing may be left of a piece, or of a whole block
        let (mut out, mut begins) = (Vec::new(), vec![0]);
        let mut works = works.into_iter();
        for x in first.windows(2) {
            out.add_each(works.by_ref().take(x[1] - x[0]).filter(|w| w.piece.size != 0));
            if out.len() != *begins.last().unwrap() {
                begins.add(out.len());
            }
        }
        Ok((out, begins))
    }
    /// What a piece was before its words were replaced.
    fn plain_text(&self, w: &Work, words: &Dictionary) -> Lease<'_, Buffer<u8>> {
        let mut plain = self.buffers.take();
        plain.resize(w.piece.size as usize);
        if w.piece.transform & WORDS != 0 {
            let good = unsafe { words.decode(w.data(), plain.mut_ptr(), plain.len()) };
            assert!(good, "words do not come back");
        } else {
            plain.copy_from_slice(w.data());
        }
        plain.clear_slack();
        plain
    }
    /// A piece of the same kind that has this text. More can be read behind it.
    fn with_words(&self, like: &Work, offset: u64, text: &[u8], words: &Dictionary) -> Work {
        let piece = Piece { offset, size: text.len() as u32, ..Default::default() };
        let mut w = Work { piece, look: like.look, separators: like.separators, ..Default::default() };
        if !words.is_empty() && !text.is_empty() {
            let mut tokens = Buffer::with_size(Dictionary::bound(text.len()) + SLACK);
            let n = unsafe { words.encode(text, like.separators, tokens.mut_ptr()) };
            if n < text.len() {
                w.piece.transform = WORDS;
                w.has(tokens, 0..n);
                return w;
            }
        }
        w.has(Buffer::copy_of(text), 0..text.len());
        w
    }

    /// Cuts a piece of text in several, about where these places of what it has become are. Its words are replaced once more, because one of
    /// them says something about the space before it.
    fn cut_text(&self, w: Work, cuts: &[usize], words: &Dictionary) -> Vec<Work> {
        let (size, coded) = (w.piece.size as usize, w.data().len());
        let plain = self.plain_text(&w, words);
        let mut borders = vec![0];
        for c in cuts.iter().filter(|c| **c != 0) {
            let at = (*c as u64 * size as u64 / coded as u64) as usize;
            // behind the next line, if it is not too long
            let line = plain[at..size.min(at + 4096)].iter().position(|b| *b == b'\n').map_or(at, |k| at + k + 1);
            if line > *borders.last().unwrap() && line < size {
                borders.add(line);
            }
        }
        borders.add(size);
        let part = |x: &[usize]| self.with_words(&w, w.piece.offset + x[0] as u64, &plain[x[0]..x[1]], words);
        heap::gather(borders.windows(2).map(part))
    }

    // ---- LZ blocks

    fn code_lane(&self, mut works: Vec<Work>) -> Res {
        self.filters.expect(works.len());
        self.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            self.job.check()?;
            let _span = trace::span("filter");
            let filter = &mut *self.filters.take();
            let done = filter.run(w.data(), self.p.place_in_file(&w.piece), &w.regions);
            if done != 0 {
                self.replace(w, &filter.main);
                w.side = core::mem::take(&mut filter.side);
                w.piece.transform |= done;
            }
            Ok(())
        })?;
        self.lz_stream(works, Lane::Code, Slot::Code, None)
    }

    /// Codes the transformed pieces with LZ. Together they form one stream whose blocks may refer to all of it. Pieces that nobody has
    /// opened yet come as they are.
    fn lz_stream(&self, mut works: Vec<Work>, lane: Lane, slot: Slot, some_free: Option<SomeFree>) -> Res {
        let (job, sequence) = (self.job, self.sequence);
        if works.is_empty() {
            return sequence.expect(slot, 0);
        }
        let mut starts = vec![0];
        for w in &mut works {
            let size = if matches!(w.data, Bytes::Nowhere) { w.piece.size as usize } else { w.data().len() };
            w.piece.coded = size as u32;
            starts.add(starts.last().unwrap() + size);
        }
        let total = *starts.last().unwrap();
        let mut stream = Buffer::<u8>::with_size(total);
        stream.clear_slack();
        let parts = Apart::new(&mut stream);
        job.pool.each_of(&mut works, Priority::Urgent, |i, w| {
            if matches!(w.data, Bytes::Nowhere) {
                job.check()?;
                self.open(w);
            }
            unsafe { parts.part(starts[i], starts[i + 1] - starts[i]) }.copy_from_slice(w.data());
            w.release();
            Ok(())
        })?;
        // One or two rounds of work for many threads, so that they come to an end together: a few large blocks would keep all others waiting, in both directions. What
        // hardly shrinks takes several times as long, also to unpack. Smaller blocks cost it nothing.
        let block = (total / (32 * self.t.rounds)).clamp(self.t.least_lz_block, self.t.lz_block);
        let most = |i: usize| if works[i].percent > 80 { block.min(M) } else { block };
        let (mut borders, mut first) = (vec![0], vec![0]);
        for i in 0..works.len() {
            let size = starts[i + 1] - borders.last().unwrap();
            let last = i + 1 == works.len();
            let next = if last { 0 } else { starts[i + 2] - starts[i + 1] };
            if last || size + next / 2 > most(i).min(most(i + 1)) || size + next > lz::MAX_BLOCK {
                borders.add(starts[i + 1]);
                first.add(i + 1);
            }
        }
        let is_little = total as u64 <= self.t.few;
        let index = if self.t.mixes && is_little { self.t.search } else { self.t.index };
        let far = {
            let _span = trace::span("(far, wall)");
            unsafe { lz::FarIndex::new(&stream, &borders, index, job.pool, Priority::Urgent) }?
        };
        let of = if lane == Lane::Text { lz::Contents::Text } else { lz::Contents::Other };
        // Two thirds of the blocks are foretold in the end. The most thorough search makes 0.2 % more of the others, for 11 % of the time of all of them. That does not count if there are only a few.
        let search = if self.t.mixes && !is_little { self.t.search.min(lz::Effort::Normal) } else { self.t.search };
        let n = borders.len() - 1;
        sequence.expect(slot, n)?;
        self.lz_space.expect(n);
        let foretell_space: Stock<foretell::Workspace> = Stock::new();
        let tried = if self.t.mixes { n } else { 0 };
        foretell_space.expect(tried);
        self.buffers.expect(n + tried);
        let works = Apart::new(&mut works);
        let sizes: Vec<AtomicU32> = (0..if capture::wanted() { n } else { 0 }).map(|_| AtomicU32::new(0)).collect();
        drop(some_free);
        // Nothing takes longer than such a block, so everything else can wait.
        job.pool.each(n, Priority::High, |b| {
            job.check()?;
            let _span = trace::span("lz");
            let (mut space, mut coded) = (self.lz_space.take(), self.buffers.take());
            let (begin, end) = (borders[b], borders[b + 1]);
            coded.resize(lz::bound(end - begin) + SLACK);
            let mut room = core::mem::take(&mut space.hints);
            let hints = far.matches(b, &mut room);
            let encode = if self.t.twice && self.p.has_little() { lz::encode_twice } else { lz::encode };
            let mut packed =
                unsafe { encode(stream.ptr(), begin, end, of, hints, search, coded.mut_ptr(), &mut space) };
            space.hints = room;
            if capture::wanted() {
                sizes[b].store(if packed == 0 { end - begin } else { packed } as u32, Ordering::Relaxed);
            }
            // The other way knows nothing of other blocks. Whoever refers to this one does not notice.
            let mut codec = Codec::Lz;
            if self.t.mixes && (1..=foretell::MAX_BLOCK).contains(&(end - begin)) {
                let _span = trace::span("foretell");
                let most = (if packed == 0 { end - begin } else { packed }) * (100 - LEAST_GAIN) / 100;
                let mut other = self.buffers.take();
                other.resize(end - begin + SLACK);
                let from = unsafe { stream.ptr().add(begin) };
                let space = &mut foretell_space.take();
                let tables = foretell::size_for(end - begin, n);
                let size = unsafe { foretell::encode(from, end - begin, tables, other.mut_ptr(), space) };
                if capture::wanted() {
                    let size = if size == 0 { end - begin } else { size };
                    capture::put("foretell.code", &[tables as u32, size as u32], &stream[begin..end]);
                }
                if size != 0 && size <= most {
                    (codec, packed) = (Codec::Foretold, size);
                    core::mem::swap(&mut *coded, &mut *other);
                }
            }
            let mut sides = ByteWriter::new();
            let own = unsafe { works.part(first[b], first[b + 1] - first[b]) };
            let mut bytes = 0;
            for w in &mut *own {
                bytes += u64::from(w.piece.size);
                if w.piece.transform & WITH_SIDE != 0 {
                    sides.sized(&w.side);
                }
                w.side = Vec::new();
            }
            let payload = matched_payload(&stream[begin..end], &coded[..packed], &sides);
            let block = Pieces::finish(codec, lane, heap::gather(own.iter().map(|w| w.piece)), &payload);
            job.done(bytes);
            sequence.put(slot, b, block, Payload::Own(payload))
        })?;
        if capture::wanted() {
            let name = match (search, self.t.index) {
                (lz::Effort::Thorough, _) => "lz3",
                (lz::Effort::Fast, _) => "lz-scattered",
                (_, lz::Effort::Quick) => "lz-much",
                _ => "lz2",
            };
            let name = format!("{name}.{}", name_of(lane));
            let sizes = sizes.iter().map(|x| x.load(Ordering::Relaxed));
            let numbers: Vec<u32> = borders.iter().map(|b| *b as u32).chain(sizes).collect();
            capture::put(&name, &numbers, &stream);
        }
        Ok(())
    }

    // ---- pictures and sound

    /// Stores a block of numbers. If it came out much larger than expected, LZ gets a try as well, and the smaller result wins.
    fn put_numbers(&self, i: usize, w: &mut Work, payload: Buffer<u8>, codec: Codec) -> Res {
        let (mut payload, mut codec, mut lane) = (payload, codec, Lane::Samples);
        // Numbers of which hardly anything is left repeat themselves, like the tone of a telephone, and LZ may see more of that.
        let repeats = payload.len() * 10 < w.piece.size as usize && self.p.has_little();
        let is_kept = !is_no_promise_kept(payload.len(), w.piece.size, w.percent);
        if repeats || !is_kept {
            let _span = trace::span("lz");
            let (mut space, mut coded) = (self.lz_space.take(), self.buffers.take());
            // the encoder reads a few bytes past the end, where another thread may be writing
            let mut bytes = Buffer::copy_of(w.data());
            bytes.clear_slack();
            coded.resize(lz::bound(bytes.len()) + SLACK);
            let (from, to, of) = (bytes.ptr(), coded.mut_ptr(), lz::Contents::Other);
            let search = if is_kept { lz::Effort::Fast } else { self.t.search };
            let size = unsafe { lz::encode(from, 0, bytes.len(), of, &[], search, to, &mut space) };
            let other = matched_payload(&bytes, &coded[..size], &ByteWriter::new());
            if other.len() < payload.len() {
                (payload, codec, lane) = (other, Codec::Lz, Lane::Code);
            }
        }
        w.piece.coded = w.piece.size;
        let block = Pieces::finish(codec, lane, vec![w.piece], &payload);
        self.job.done(w.piece.size.into());
        w.release();
        self.sequence.put(Slot::Samples, i, block, Payload::Own(payload))
    }

    fn samples_lane(&self, mut works: Vec<Work>) -> Res {
        let (job, sequence, n) = (self.job, self.sequence, works.len());
        sequence.expect(Slot::Samples, n)?;
        self.samples_space.expect(n);
        self.buffers.expect(n);
        // early, because these are the last to work on the group's own memory
        job.pool.each_of(&mut works, Priority::Urgent, |i, w| {
            job.check()?;
            let _span = trace::span("samples");
            let table = w.table.take();
            let table = table.and_then(|t| table_payload(w.data(), &t.0, &mut columns::Workspace::default()));
            if let Some(payload) = table {
                return self.put_numbers(i, w, payload, Codec::Columns);
            }
            let (mut space, mut coded) = (self.samples_space.take(), self.buffers.take());
            let mut shape = w.shape.unwrap_or_else(no_table);
            let first = shape;
            let mut payload = samples_payload(w.data(), &shape, &mut coded, &mut space)?;
            // Which of two channels comes first makes no difference for most sounds. But after something else, like the headers
            // in a tar file, the filter recovers much sooner in one of the orders, and only trying tells in which.
            if self.t.search == lz::Effort::Thorough && shape.channels == 2 && shape.row == 0 {
                shape.skip += u32::from(shape.width);
                let other = samples_payload(w.data(), &shape, &mut coded, &mut space)?;
                if other.len() < payload.len() {
                    payload = other;
                }
            }
            if capture::wanted() {
                let tried = [first, shape];
                record_samples(w.data(), if shape == first { &tried[..1] } else { &tried }, payload.len());
            }
            self.put_numbers(i, w, payload, Codec::Samples)
        })
    }

    /// Photographs. Small ones share a block, so that the later ones find models that have learned something.
    fn photos_lane(&self, owner: Arc<Owner>) -> Res {
        let (p, photos) = (self.p, self.p.photos);
        let most = size_of_parts(photos.iter().map(|x| x.size).sum());
        let (mut borders, mut size) = (vec![0], 0);
        for (i, x) in photos.iter().enumerate() {
            if size != 0 && size + x.size > most {
                borders.add(i);
                size = 0;
            }
            size += x.size;
        }
        if size != 0 {
            borders.add(photos.len());
        }
        let n = borders.len() - 1;
        p.sequence.expect(Slot::Photos, n)?;
        let space: Stock<jpeg::Workspace> = Stock::new();
        space.expect(n);
        p.job.pool.each(n, Priority::High, |b| {
            p.job.check()?;
            let _span = trace::span("photos");
            let own = &photos[borders[b]..borders[b + 1]];
            // `owner` keeps them until all are done
            let bytes = |x: &Photo| unsafe { p.raw.part(x.at as usize, x.size as usize) };
            let parts: Vec<jpeg::Piece> = heap::gather(own.iter().map(|x| jpeg::Piece {
                head: &x.head,
                part: x.part,
                scans: x.scans.as_deref(),
                bytes: bytes(x),
            }));
            let coded = unsafe { jpeg::encode(&parts, &mut space.take()) };
            let pieces: Vec<Piece> = heap::gather(own.iter().map(|x| {
                let size = x.size as u32;
                Piece { offset: p.live.live_at(x.at), size, coded: size, ..Default::default() }
            }));
            let bytes = own.iter().map(|x| x.size).sum::<u64>();
            // something in there may turn out not to be as the standard wants it
            let (codec, lane, payload) = match coded.filter(|x| (x.len() as u64) < bytes) {
                Some(x) => (Codec::Photos, Lane::Samples, Buffer::copy_of(&x)),
                None => (Codec::Stored, Lane::Stored, joined(&heap::gather(parts.iter().map(|x| x.bytes)))),
            };
            let block = Pieces::finish(codec, lane, pieces, &payload);
            p.job.done(bytes);
            p.sequence.put(Slot::Photos, b, block, Payload::Own(payload))
        })?;
        drop(owner);
        Ok(())
    }

    // ---- everything together

    /// Finds the right lane for each piece.
    fn sort_out_binary(&self, mut works: Vec<Work>, survey: &Survey) -> Res<Binaries> {
        let p = self.p;
        let few = works.iter().map(|w| u64::from(w.piece.size)).sum::<u64>() <= self.t.few;
        p.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            self.open(w);
            if let Some((shape, is_sound)) = p.shape_of(&w.piece) {
                (w.shape, w.is_sound, w.is_picture) = (Some(shape), is_sound, !is_sound);
            }
            if w.look == Look::Random || w.shape.is_some() {
                return Ok(());
            }
            p.job.check()?;
            let _span = trace::span("find code");
            let mut regions = core::mem::take(&mut w.regions);
            Pieces::find_code(w.data(), p.place_in_file(&w.piece), &mut regions);
            w.regions = regions;
            Ok(())
        })?;
        let could_be_numbers = |w: &Work| w.look != Look::Random && w.shape.is_none() && w.regions.is_empty();
        if few {
            let mut parts = heap::list(works.len());
            for w in works {
                if could_be_numbers(&w) { w.divide(PART, &mut parts) } else { parts.add(w) }
            }
            works = parts;
        }
        let arenas = Stock::new();
        arenas.expect(works.len());
        p.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            if could_be_numbers(w) {
                p.job.check()?;
                let data = w.data();
                let copy = |from: usize, to: &mut [u8]| to.copy_from_slice(&data[from..][..to.len()]);
                let shape = Pieces::guess_shape(data.len(), 0, data, &copy, &arenas, true);
                let table = || Pieces::find_table(data.len(), data, &copy, &arenas);
                (w.shape, w.table) = (shape, if shape.is_none() { table() } else { None });
            }
            Ok(())
        })?;
        let whole = usize::MAX;
        let asking = Asking {
            effort: self.t.search,
            together: if few { self.t.together.min(PART as u64) } else { self.t.together },
            // the best search takes much longer than this
            try_all: few && self.t.search == lz::Effort::Thorough,
        };
        let parties = p.decide(survey, &mut works, |w, _, _| (w.data(), 0), whole, 2 * CELL, asking, &arenas, None)?;
        let mut out = Binaries::default();
        for x in parties {
            let to = match x.fate {
                Fate::Stored => &mut out.stored,
                Fate::Dense => &mut out.dense,
                Fate::Samples => &mut out.samples,
                Fate::Table => &mut out.tables,
                Fate::Matched | Fate::Scattered => &mut out.codes,
            };
            for w in &mut works[x.first..x.last] {
                w.percent = x.percent;
                if !matches!(x.fate, Fate::Matched | Fate::Scattered) {
                    w.regions.clear();
                }
                let w = core::mem::take(w);
                // Parts that go the same way become one piece again. Numbers have to be the same ones for that.
                match to.last_mut() {
                    Some(last) if last.goes_on_in(&w) && (x.fate != Fate::Samples || last.is_same_in(&w)) => {
                        last.join(w);
                    }
                    _ => to.add(w),
                }
            }
        }
        Ok(out)
    }

    // ---- as it is

    /// Small stretches share a block.
    fn stored_lane(&self, mut works: Vec<Work>) -> Res {
        let (job, sequence) = (self.job, self.sequence);
        let mut borders = vec![0];
        let mut size = 0;
        for (i, w) in works.iter().enumerate() {
            if size != 0 && size + w.piece.size as usize > 4 * M {
                borders.add(i);
                size = 0;
            }
            size += w.piece.size as usize;
        }
        if size != 0 {
            borders.add(works.len());
        }
        let n = borders.len() - 1;
        sequence.expect(Slot::Stored, n)?;
        let works = Apart::new(&mut works);
        job.pool.each(n, Priority::Normal, |b| {
            job.check()?;
            let _span = trace::span("stored");
            let own = unsafe { works.part(borders[b], borders[b + 1] - borders[b]) };
            let bytes: usize = own.iter().map(|w| w.piece.size as usize).sum();
            let mut payload = Buffer::<u8>::with_size(bytes);
            let mut to = 0;
            for w in &mut *own {
                payload[to..to + w.data().len()].copy_from_slice(w.data());
                to += w.data().len();
                w.release();
                w.piece.coded = w.piece.size;
                w.piece.transform = 0;
            }
            let pieces: Vec<Piece> = heap::gather(own.iter().map(|w| w.piece));
            let block = Pieces::finish(Codec::Stored, Lane::Stored, pieces, &payload);
            job.done(bytes as u64);
            sequence.put(Slot::Stored, b, block, Payload::Own(payload))
        })
    }

    // ---- everything together

    fn run(&self, survey: &Survey, words: &Dictionary, owner: Arc<Owner>) -> Res {
        let p = self.p;
        let (plain, binary): (Vec<Extent>, Vec<Extent>) = p.extents(survey).into_iter().partition(|e| e.look.is_text());
        let text: u64 = plain.iter().map(|e| e.size).sum();
        // small amounts are cut finer, so that many threads have something to do
        let piece = (text / 32).clamp(M as u64 / 2, self.t.text_piece as u64);
        let (mut texts, mut others) = (Vec::new(), Vec::new());
        for e in &plain {
            Pieces::cut(e, piece, &mut texts, false);
        }
        p.look_closer(&mut texts, survey);
        for e in &p.end_at_files(&binary) {
            Pieces::cut(e, self.t.code_piece as u64, &mut others, false);
        }
        // from here on only the pieces that still need the group's memory keep it
        for w in texts.iter_mut().chain(&mut others) {
            w.owner = Some(owner.clone());
        }
        std::thread::scope(|scope| {
            // each lane is a chain of parallel steps; their own threads only wait
            let a = Aside::new(scope, || self.text_lane(texts, words, None))?;
            let kept = owner.clone();
            let photos = Aside::new(scope, move || self.photos_lane(kept))?;
            let b = Aside::new(scope, move || {
                let sorts = self.sort_out_binary(others, survey)?;
                let mut owner = Some(owner);
                if sorts.dense.is_empty() {
                    owner = None;
                }
                std::thread::scope(|scope| {
                    let x = Aside::new(scope, || self.sort_all(sorts.tables, Lane::Table))?;
                    let y = Aside::new(scope, || self.samples_lane(sorts.samples))?;
                    let z = Aside::new(scope, || self.stored_lane(sorts.stored))?;
                    let q = Aside::new(scope, || match owner {
                        Some(owner) => encode_dense(p, sorts.dense, owner),
                        None => p.sequence.expect(Slot::Dense, 0),
                    })?;
                    let codes = self.code_lane(sorts.codes);
                    x.get().and(y.get()).and(z.get()).and(q.get()).and(codes)
                })
            })?;
            // Of little text it shows in the end whether there is any need for its words.
            let is_little = text <= LITTLE;
            let dictionary = if is_little { Ok(()) } else { put_dictionary(words, p.sequence) };
            let uses_words = a.get();
            let none = Dictionary::default();
            let dictionary = match uses_words {
                Ok(uses_them) if is_little => put_dictionary(if uses_them { words } else { &none }, p.sequence),
                Ok(_) => dictionary,
                Err(e) => Err(e),
            };
            dictionary.and(b.get()).and(photos.get())
        })
    }
}

/// Everything as it is.
pub fn store_all(p: &Pieces, scratch: bool, owner: Arc<Owner>) -> Res {
    for slot in Slot::ALL {
        if slot != Slot::Stored {
            p.sequence.expect(slot, 0)?;
        }
    }
    let mut works = Vec::new();
    let all = Extent { offset: 0, size: p.live.size(), look: Look::Random, prose: 0 };
    if all.size != 0 {
        Pieces::cut(&all, 4 * M as u64, &mut works, false);
    }
    let coder = Coder::new(p, &MAXIMUM, scratch, None);
    for w in &mut works {
        w.owner = Some(owner.clone());
        coder.open(w);
    }
    drop(owner);
    coder.stored_lane(works)
}

/// `much`: see `RawGroup::much`.
pub fn encode_thoroughly(
    p: &Pieces, scratch: bool, survey: &Survey, level: Level, much: bool, words: &Dictionary, owner: Arc<Owner>,
) -> Res {
    let tuning = match level {
        Level::Ultra => &ULTRA,
        Level::Maximum => &MAXIMUM,
        _ if much => &MUCH,
        _ => &STANDARD,
    };
    Coder::new(p, tuning, scratch, None).run(survey, words, owner)
}

/// For blocks of text in the direct way that are so large that threads share the steps of each, see `Coder::sort_text`. Whoever finds a block that nobody has begun does that first.
/// Nothing is announced to its stocks: what the direct way takes comes from the arena of its task and goes back there.
pub fn for_large_blocks<'a>(p: &'a Pieces<'a>) -> Coder<'a> {
    Coder { steps: Priority::Normal, ..Coder::new(p, &STANDARD, false, None) }
}

/// Text gains a good deal from larger blocks and from repeats far away. As long as there is only little of it, not all
/// threads would have something to do anyway if every block was a task of its own; here they share the steps of each.
/// `some_free`: threads for the steps before the long ones.
pub fn encode_little_text(p: &Pieces, works: Vec<Work>, words: &Dictionary, bring: Bring, some_free: SomeFree) -> Res {
    Coder::new(p, &STANDARD, false, Some(bring)).text_lane(works, words, Some(some_free)).map(|_| ())
}
/// Values that come again all over the group, see `Fate::Scattered`.
pub fn encode_scattered(p: &Pieces, works: Vec<Work>, slot: Slot, bring: Bring, some_free: SomeFree) -> Res {
    let nothing_else = works.iter().all(|w| w.percent >= 90);
    Coder::new(p, if nothing_else { &SCATTERED } else { &STANDARD }, false, Some(bring)).lz_stream(
        works,
        Lane::Code,
        slot,
        Some(some_free),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bonus of LZ grows with the text that it sees.
    #[test]
    fn what_lies_far_away() {
        const { assert!(LZ_HANDICAP < 1.0 && MIX_HANDICAP_ALONE < MIX_HANDICAP) };
        let near = |(a, b): (f32, f32), c: f32, d: f32| (a - c).abs() < 1e-3 && (b - d).abs() < 1e-3;
        assert!(near(against_mix(M, M), 1.0, MIX_HANDICAP_ALONE), "nothing else is there");
        assert!(near(against_mix(4 * M, M), (1.0 + LZ_HANDICAP) / 2.0, (MIX_HANDICAP_ALONE + MIX_HANDICAP) / 2.0));
        for all in [16 * M, 900 * M, 1 << 40] {
            assert!(near(against_mix(all, M), LZ_HANDICAP, MIX_HANDICAP), "{all}");
        }
    }

    /// A larger sample is only worth its time if another way could still win.
    #[test]
    fn open_questions() {
        // sorted, with LZ, foretold by many contexts
        for (prices, look, open) in [
            ([0.30, 0.30, 0.20], Look::Text, false),
            ([0.30, 0.20, 0.30], Look::Text, false),
            ([0.20, 0.30, 0.30], Look::Text, false),
            ([0.215, 0.40, 0.20], Look::Text, true), // the first and the last
            ([0.40, 0.22, 0.20], Look::Text, true),  // LZ may find more than it shows
            ([0.40, 0.235, 0.20], Look::Text, false),
            ([0.20, 0.20, 0.40], Look::Prose, false), // but not in prose
            ([0.20, 0.185, 0.40], Look::Prose, true),
        ] {
            let [sorted, matched, mixed] = prices;
            let prices = [sorted, matched, mixed, sorted];
            assert_eq!(is_open(&prices, look), open, "{prices:?}, {look:?}");
        }
    }

    #[test]
    fn trends_go_on() {
        let near = |a: f32, b: f32| assert!((a / b - 1.0).abs() < 1e-5, "{a} instead of {b}");
        // no more than there was, half as much again for twice as much, and so on
        for (more, expected) in [(0, 0.2), (16, 0.1), (32, 0.05), (48, 0.025), (64, 0.0125), (8, 0.2 / 2f32.sqrt())] {
            near(follow_trend(0.2, 0.8, more), expected);
        }
        near(follow_trend(0.5, 0.5, 21), 0.5);
        near(follow_trend(0.3, 0.2, 10), 0.3 * 1.5f32.powf(10.0 / 32.0));
    }
}
