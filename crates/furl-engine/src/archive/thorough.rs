//! The thorough way to pack a group: lanes for text, tables, programs, numbers and the rest run side by side, and each is a
//! chain of steps in which all threads take part.
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::Arc;

use super::classify::{CELL, Look, Survey, TrialSpace, try_text};
use super::direct::encode_dense;
use super::group::{Owner, RawBytes};
use super::index::{Block, CODE, Codec, Lane, NARROW, Piece, REPEATS, REVERSED, WORDS};
use super::photos::{Photo, size_of_parts};
use super::pieces::*;
use crate::Level;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::capture;
use crate::base::heap::{self, Roomy};
use crate::base::memory::Stock;
use crate::base::pool::Priority;
use crate::base::{Apart, Buffer, Res, SLACK, trace};
use crate::codec::text::words::Dictionary;
use crate::codec::text::{lzp, wide};
use crate::codec::{bwt, exe, jpeg, lz, runs, samples};

// How text is divided between sorting and LZ. A sample does not show what a block of several megabytes does for sorting,
// nor what LZ finds farther away. In prose the first counts more, elsewhere the second.
const LZ_HANDICAP: f32 = 0.93;
const LZ_HANDICAP_IN_PROSE: f32 = 1.04;
/// Pieces have words and phrases in common, which is only saved when they go the same way. So changing the way costs
/// something, in bytes.
const CHANGE_OF_WAY: f32 = 25_000.0;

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
    /// Symbols coded in one go, at least; twice as many at most.
    sorted_part: usize,
    // Shortest repeats taken out before sorting.
    text_repeat: u32,
    table_repeat: u32,
    /// Of the blocks for LZ, and how thoroughly the whole stream of them is searched for repeats that are far apart.
    search: lz::Effort,
    index: lz::Effort,
    /// So many neighbouring bytes of a kind that is neither text nor table are coded in the same way.
    together: u64,
    /// How much of a piece of text is tried in different ways, and from how many places that comes. If it is one, that is the middle.
    text_trial: usize,
    trial_parts: usize,
}
const MAXIMUM: Tuning = Tuning {
    text_block: 16 * M,
    table_block: 4 * M,
    text_piece: 2 * M,
    code_piece: M,
    least_lz_block: 4 * M,
    lz_block: 4 * M,
    sorted_part: M,
    text_repeat: 192,
    table_repeat: 64,
    search: lz::Effort::Thorough,
    index: lz::Effort::Thorough,
    together: 4 * M as u64,
    text_trial: M / 2,
    trial_parts: 16,
};
/// For the standard level, when time is not what counts most.
const STANDARD: Tuning = Tuning {
    text_block: 8 * M,
    table_block: 2 * M,
    text_piece: M,
    code_piece: M,
    least_lz_block: M,
    lz_block: 2 * M,
    sorted_part: M / 2,
    text_repeat: 192,
    table_repeat: 64,
    search: lz::Effort::Normal,
    index: lz::Effort::Normal,
    together: 4 * M as u64,
    text_trial: 128 * 1024,
    trial_parts: 1,
};

/// For values that come again all over the group, if there is nothing else to be found: then a quick search will do.
const SCATTERED: Tuning =
    Tuning { least_lz_block: M / 2, lz_block: M, search: lz::Effort::Fast, index: lz::Effort::Fast, ..STANDARD };
/// For the standard level, if there is so much in many files that it takes several groups. Tar reads one file after the other, so there is more
/// time than for a big file: Furl still is quicker than tar and zstd, and the archive gets a quarter smaller than the direct way makes it.
/// The settings are those that lose least for the time they save.
const MUCH: Tuning =
    Tuning { least_lz_block: M, lz_block: M, index: lz::Effort::Quick, together: 16 * M as u64, ..STANDARD };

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

#[derive(Default)]
struct FilterSpace {
    filter: exe::Encoder,
    main: Buffer<u8>,
}

/// Brings the bytes of a piece.
type Bring<'a> = &'a (dyn Fn(&mut Work) + Sync);

struct Coder<'a> {
    p: &'a Pieces<'a>,
    t: &'static Tuning,
    /// Whether the group's memory may be overwritten.
    scratch: bool,
    /// For pieces that do not lie in the group's memory.
    bring: Option<Bring<'a>>,

    // Working memory, shared by all lanes.
    sort_space: Stock<bwt::Workspace>,
    run_space: Stock<runs::Workspace>,
    repeat_space: Stock<lzp::Workspace>,
    lz_space: Stock<lz::Workspace>,
    trial_space: Stock<TrialSpace>,
    samples_space: Stock<samples::Workspace>,
    buffers: Stock<Buffer<u8>>,
    filter_space: Stock<FilterSpace>,
}

/// Neighbouring pieces that are sorted together.
#[derive(Default)]
struct SortJob {
    works: core::ops::Range<usize>,
    symbols: usize,
    /// Symbols coded in one go.
    part: usize,
}

/// What a piece of text takes, sorted or with LZ.
#[derive(Clone, Copy, Default)]
struct Price {
    sorted: f32,
    matched: f32,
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
            scratch,
            bring,
            sort_space: Stock::new(),
            run_space: Stock::new(),
            repeat_space: Stock::new(),
            lz_space: Stock::new(),
            trial_space: Stock::new(),
            samples_space: Stock::new(),
            buffers: Stock::new(),
            filter_space: Stock::new(),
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
        self.p.job.pool.each_of(works, Priority::Urgent, |_, w| {
            self.p.job.check()?;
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
        let job = &self.p.job;
        job.check()?;
        let (mut text, mut sorted) = (self.buffers.take(), self.buffers.take());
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
        sorted.resize(n + SLACK);
        let mut starts = [0; bwt::MAX_LANES];
        let starts = &mut starts[..lanes_for(n)];
        job.check()?;
        {
            let mut space = self.sort_space.take();
            let (from, to) = (text.ptr(), sorted.mut_ptr());
            if helpers < 2 || n < 256 << 10 {
                let _span = trace::span("sort");
                unsafe { bwt::forward(from, n, to, starts, &mut space) };
            } else {
                let sort = unsafe { bwt::ForwardJob::new(from, n, to, starts, &mut space, helpers) };
                job.pool.each(helpers, Priority::Urgent, |_| {
                    job.check()?;
                    let _span = trace::span("sort");
                    sort.work();
                    Ok(())
                })?;
                sort.finish();
            }
        }
        let symbols = &sorted[..n];
        let parts = ((n + s.part / 2) / s.part).max(1);
        let mut coded: Vec<Buffer<u8>> = Vec::new();
        coded.resize_with(parts, Buffer::new);
        self.run_space.expect(parts);
        job.pool.each_of(&mut coded, Priority::Urgent, |k, coded| {
            job.check()?;
            let part = &symbols[part_begin(n, k, parts)..part_begin(n, k + 1, parts)];
            let _span = trace::span("runs");
            let mut space = self.run_space.take();
            coded.resize(runs::bound(part.len()));
            // each part may read a little past its end, which is the next part or slack
            let size = unsafe { runs::encode(part.as_ptr(), part.len(), coded.mut_ptr(), &mut space) };
            coded.resize(if size < part.len() { size } else { 0 }); // empty: goes out as it is
            Ok(())
        })?;
        let spans: Vec<&[u8]> = coded.iter().map(|c| &c[..]).collect();
        if capture::wanted() {
            record_sorting(lane, &text[..n], symbols, &spans);
        }
        let payload = sorted_payload(symbols, starts, &spans);
        let block = Pieces::finish(Codec::Sorted, lane, pieces, &payload);
        job.done(bytes);
        Ok((block, payload))
    }

    fn sort_all(&self, mut works: Vec<Work>, lane: Lane) -> Res {
        let (job, sequence) = (&self.p.job, self.p.sequence);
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

    /// Which pieces go to LZ: the cheapest way through all of them.
    fn choose_ways(prices: &[Price]) -> Vec<bool> {
        // the lowest total up to here for both ways, and which way the piece before went then
        let (mut sorted, mut matched) = (0f32, 0f32);
        let mut before = heap::list(prices.len());
        for p in prices {
            before.add([matched + CHANGE_OF_WAY < sorted, matched <= sorted + CHANGE_OF_WAY]);
            let (s, m) = (sorted.min(matched + CHANGE_OF_WAY), matched.min(sorted + CHANGE_OF_WAY));
            sorted = s + p.sorted;
            matched = m + p.matched;
        }
        let mut ways = heap::filled(false, prices.len());
        let mut way = matched < sorted;
        for (to, before) in ways.iter_mut().zip(before).rev() {
            *to = way;
            way = before[usize::from(way)];
        }
        ways
    }

    /// Judges by samples of the piece. Both ways make more of more data, but not to the same degree. Where that leads to shows
    /// when a quarter as much is tried as well: for some data a small sample makes both look alike, and yet sorting is ahead
    /// by a third in the end.
    fn guess(&self, w: &Work) -> Price {
        let (data, trial, parts) = (w.data(), self.t.text_trial, self.t.trial_parts);
        let mut space = self.trial_space.take();
        let mut per_byte = |size| try_text(data, size, parts, self.t.search, &mut space);
        let mut price = per_byte(trial);
        // Samples from everywhere tell about the whole piece, and one from the middle about its surroundings.
        let more = match parts {
            1 if trial * 2 < data.len() => 32,
            1 => 0,
            _ => lz::log2_16(data.len() as u32).saturating_sub(lz::log2_16(trial as u32)),
        };
        if more != 0 {
            for (x, less) in price.iter_mut().zip(per_byte(trial / 4)) {
                *x = follow_trend(*x, less, more);
            }
        }
        let size = data.len() as f32;
        let handicap = if w.look == Look::Prose { LZ_HANDICAP_IN_PROSE } else { LZ_HANDICAP };
        Price { sorted: price[0] * size, matched: price[1] * size * handicap }
    }

    fn text_lane(&self, mut works: Vec<Work>, words: &Dictionary) -> Res {
        // Replace the words, then see on a sample what sorting and LZ make of the piece. Sorting is best for prose and
        // markup; LZ for data tables, generated files and code that keeps repeating its neighbours.
        let mut prices = heap::filled(Price::default(), works.len());
        self.buffers.expect(works.len());
        self.trial_space.expect(works.len());
        let pieces = Apart::new(&mut works);
        self.p.job.pool.each_of(&mut prices, Priority::Urgent, |i, price| {
            self.p.job.check()?;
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
                    self.replace(w, &tokens[..n]);
                    w.piece.transform |= WORDS;
                }
            }
            let _span = trace::span("trial");
            *price = self.guess(w);
            Ok(())
        })?;
        let (mut sorted, mut matched) = (Vec::new(), Vec::new());
        for (w, by_matches) in works.into_iter().zip(Self::choose_ways(&prices)) {
            if by_matches { &mut matched } else { &mut sorted }.add(w);
        }
        std::thread::scope(|scope| {
            let aside = Aside::new(scope, || self.lz_stream(matched, Lane::Text, Slot::MatchedText))?;
            self.sort_all(sorted, Lane::Text).and(aside.get())
        })
    }

    // ---- LZ blocks

    fn code_lane(&self, mut works: Vec<Work>) -> Res {
        self.filter_space.expect(works.iter().filter(|w| !w.regions.is_empty()).count());
        self.p.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            if w.regions.is_empty() {
                return Ok(());
            }
            self.p.job.check()?;
            let _span = trace::span("filter");
            let space = &mut *self.filter_space.take();
            let mut side = core::mem::take(&mut w.side);
            // `main` never gets larger than the data was
            unsafe { space.filter.encode(w.data(), &w.regions, &mut space.main, &mut side) };
            w.side = side;
            self.replace(w, &space.main);
            w.piece.transform |= CODE;
            Ok(())
        })?;
        self.lz_stream(works, Lane::Code, Slot::Code)
    }

    /// Codes the transformed pieces with LZ. Together they form one stream whose blocks may refer to all of it. Pieces that nobody has
    /// opened yet come as they are.
    fn lz_stream(&self, mut works: Vec<Work>, lane: Lane, slot: Slot) -> Res {
        let (job, sequence) = (&self.p.job, self.p.sequence);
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
        // Two rounds of work for many threads, so that they come to an end together. What hardly shrinks takes several times as long, also to
        // unpack. Smaller blocks cost it nothing.
        let block = (total / 64).clamp(self.t.least_lz_block, self.t.lz_block);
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
        let far = {
            let _span = trace::span("(far, wall)");
            unsafe { lz::FarIndex::new(&stream, &borders, self.t.index, job.pool, Priority::Urgent) }?
        };
        let n = borders.len() - 1;
        sequence.expect(slot, n)?;
        self.lz_space.expect(n);
        self.buffers.expect(n);
        let works = Apart::new(&mut works);
        let sizes: Vec<AtomicU32> = (0..if capture::wanted() { n } else { 0 }).map(|_| AtomicU32::new(0)).collect();
        // Nothing takes longer than such a block, so everything else can wait.
        job.pool.each(n, Priority::High, |b| {
            job.check()?;
            let _span = trace::span("lz");
            let (mut space, mut coded) = (self.lz_space.take(), self.buffers.take());
            let (begin, end) = (borders[b], borders[b + 1]);
            coded.resize(lz::bound(end - begin) + SLACK);
            let mut room = core::mem::take(&mut space.hints);
            let hints = far.matches(b, &mut room);
            let packed =
                unsafe { lz::encode(stream.ptr(), begin, end, hints, self.t.search, coded.mut_ptr(), &mut space) };
            space.hints = room;
            if capture::wanted() {
                sizes[b].store(if packed == 0 { end - begin } else { packed } as u32, Ordering::Relaxed);
            }
            let mut sides = ByteWriter::new();
            let own = unsafe { works.part(first[b], first[b + 1] - first[b]) };
            let mut bytes = 0;
            for w in &mut *own {
                bytes += u64::from(w.piece.size);
                if w.piece.transform & CODE != 0 {
                    sides.sized(&w.side);
                }
                w.side = Vec::new();
            }
            let payload = matched_payload(&stream[begin..end], &coded[..packed], &sides);
            let block = Pieces::finish(Codec::Lz, lane, heap::gather(own.iter().map(|w| w.piece)), &payload);
            job.done(bytes);
            sequence.put(slot, b, block, Payload::Own(payload))
        })?;
        if capture::wanted() {
            let name = match (self.t.search, self.t.index) {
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

    fn samples_lane(&self, mut works: Vec<Work>) -> Res {
        let (job, sequence, n) = (&self.p.job, self.p.sequence, works.len());
        sequence.expect(Slot::Samples, n)?;
        self.samples_space.expect(n);
        self.buffers.expect(n);
        // early, because these are the last to work on the group's own memory
        job.pool.each_of(&mut works, Priority::Urgent, |i, w| {
            job.check()?;
            let _span = trace::span("samples");
            let (mut space, mut coded) = (self.samples_space.take(), self.buffers.take());
            let mut shape = w.shape.unwrap();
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
            w.piece.coded = w.piece.size;
            let block = Pieces::finish(Codec::Samples, Lane::Samples, vec![w.piece], &payload);
            job.done(w.piece.size.into());
            w.release();
            sequence.put(Slot::Samples, i, block, Payload::Own(payload))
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
        let arenas = Stock::new();
        arenas.expect(works.len());
        p.job.pool.each_of(&mut works, Priority::Urgent, |_, w| {
            self.open(w);
            w.shape = p.shape_of(&w.piece);
            w.is_sound = w.shape.is_some();
            if w.look == Look::Random || w.is_sound {
                return Ok(());
            }
            p.job.check()?;
            let _span = trace::span("find code");
            let mut regions = core::mem::take(&mut w.regions);
            Pieces::find_code(w.data(), p.place_in_file(&w.piece), &mut regions);
            w.regions = regions;
            if w.regions.is_empty() {
                let data = w.data();
                let copy = |from: usize, to: &mut [u8]| to.copy_from_slice(&data[from..][..to.len()]);
                w.shape = Pieces::guess_shape(data.len(), 0, data, &copy, &arenas, true);
            }
            Ok(())
        })?;
        let whole = usize::MAX;
        let effort = (self.t.search, self.t.together);
        let parties = p.decide(survey, &mut works, |w, _| w.data(), whole, 2 * CELL, effort, &arenas, None)?;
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
                to.add(core::mem::take(w));
            }
        }
        Ok(out)
    }

    // ---- as it is

    /// Small stretches share a block.
    fn stored_lane(&self, mut works: Vec<Work>) -> Res {
        let (job, sequence) = (&self.p.job, self.p.sequence);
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
            let a = Aside::new(scope, || self.text_lane(texts, words))?;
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
            let dictionary = put_dictionary(words, p.sequence);
            a.get().and(b.get()).and(photos.get()).and(dictionary)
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
        Level::Maximum => &MAXIMUM,
        _ if much => &MUCH,
        _ => &STANDARD,
    };
    Coder::new(p, tuning, scratch, None).run(survey, words, owner)
}

/// Text gains a good deal from larger blocks and from repeats far away. As long as there is only little of it, not all
/// threads would have something to do anyway if every block was a task of its own; here they share the steps of each.
pub fn encode_little_text(p: &Pieces, works: Vec<Work>, words: &Dictionary, bring: Bring) -> Res {
    Coder::new(p, &STANDARD, false, Some(bring)).text_lane(works, words)
}
/// Values that come again all over the group, see `Fate::Scattered`.
pub fn encode_scattered(p: &Pieces, works: Vec<Work>, slot: Slot, bring: Bring) -> Res {
    let nothing_else = works.iter().all(|w| w.percent >= 90);
    Coder::new(p, if nothing_else { &SCATTERED } else { &STANDARD }, false, Some(bring)).lz_stream(
        works,
        Lane::Code,
        slot,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
