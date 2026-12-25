//! Tells what kind of data something is, to pick the way it is compressed.
use core::arch::x86_64::*;
use core::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

use super::group::FilePart;
use super::index::{Lane, LiveMap};
use super::repeats::chosen;
use crate::base::heap::{self, Roomy};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Pool, Priority};
use crate::base::{Buffer, Res, SLACK, load, trace};
use crate::codec::text::{wide, words};
use crate::codec::{bwt, lz, quick, runs, samples};

/// Unit of the first look.
pub const CELL: u64 = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
#[repr(u8)]
pub enum Look {
    /// Written for people, possibly with some markup.
    Prose,
    /// Source code, logs, numbers written out, dense markup.
    #[default]
    Text,
    /// Anything else that can be compressed.
    Binary,
    /// Already compressed or encrypted.
    Random,
}
impl Look {
    pub const fn is_text(self) -> bool {
        matches!(self, Look::Prose | Look::Text)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Impression {
    pub look: Look,
    /// All byte values are about equally frequent: most of it is packed already, if not all.
    pub dense: bool,
    /// Text that is in UTF-16, or some of it.
    pub wide: bool,
}

struct Histogram {
    n: [u32; 256],
    total: u64,
}
impl Histogram {
    fn new(parts: &[&[u8]]) -> Self {
        let mut h = Self { n: [0; 256], total: 0 };
        for d in parts {
            h.add(d);
        }
        h
    }
    fn add(&mut self, d: &[u8]) {
        self.total += d.len() as u64;
        let mut h = [[0u32; 256]; 4];
        let (eights, rest) = d.as_chunks::<8>();
        for x in eights {
            let v = u64::from_le_bytes(*x);
            let byte = |shift: u32| (v >> shift & 255) as usize;
            h[0][byte(0)] += 1;
            h[1][byte(8)] += 1;
            h[2][byte(16)] += 1;
            h[3][byte(24)] += 1;
            h[0][byte(32)] += 1;
            h[1][byte(40)] += 1;
            h[2][byte(48)] += 1;
            h[3][byte(56)] += 1;
        }
        for &b in rest {
            h[0][usize::from(b)] += 1;
        }
        for (c, n) in self.n.iter_mut().enumerate() {
            *n += h[0][c] + h[1][c] + h[2][c] + h[3][c];
        }
    }
}

/// Whether data with many bytes above 127 is text in UTF-8, as good as all of it. In most scripts but the Latin one,
/// nearly every letter takes two or three such bytes. Nothing else follows its rules by accident.
fn is_utf8(d: &[u8]) -> bool {
    let (mut wrong, mut i) = (0, 3);
    unsafe {
        let at_least = |v, least: u8| _mm256_cmpeq_epi8(_mm256_max_epu8(v, _mm256_set1_epi8(least as i8)), v);
        while i + 32 <= d.len() {
            let p = d.as_ptr().add(i);
            let now: __m256i = load(p);
            // two to four bytes make a letter: the first one says how many follow, and only they are 0x80 to 0xbf
            let follows = _mm256_andnot_si256(at_least(now, 0xc0), at_least(now, 0x80));
            let should = _mm256_or_si256(
                at_least(load(p.sub(1)), 0xc0),
                _mm256_or_si256(at_least(load(p.sub(2)), 0xe0), at_least(load(p.sub(3)), 0xf0)),
            );
            wrong += _mm256_movemask_epi8(_mm256_xor_si256(follows, should)).count_ones() as usize;
            i += 32;
        }
    }
    i > 3 && wrong * 200 <= i
}

/// `d`: some of what was counted.
fn judge(d: &[u8], h: &Histogram) -> Impression {
    let n = h.total;
    let (mut plain, mut high, mut control, mut squares, mut letters) = (0, 0, 0, 0u64, 0);
    for (c, &k) in h.n.iter().enumerate() {
        let k = u64::from(k);
        squares += k * k;
        if c >= 0x80 || (c as u8).is_ascii_alphabetic() {
            letters += k;
        }
        if c >= 0x80 {
            high += k;
        } else if if c >= 32 { c != 127 } else { matches!(c, 9 | 10 | 13) } {
            plain += k;
        } else if c != 0 {
            control += k;
        }
    }
    let zeros = u64::from(h.n[0]);
    // Tar files put blocks of zeros between texts, hence some patience with zeros but not with control bytes.
    if control * 200 <= n && zeros * 6 <= n && (if high * 3 <= n { plain * 10 >= n * 6 } else { is_utf8(d) }) {
        // digits only or words: both are text here; brackets and underscores tell programs from prose
        let technical: u64 = [b'_', b'(', b'{'].iter().map(|&c| u64::from(h.n[usize::from(c)])).sum();
        let prose = technical * 1000 < n * 6 && letters * 100 > n * 58;
        return Impression { look: if prose { Look::Prose } else { Look::Text }, ..Default::default() };
    }
    // Uniform bytes: the sum of squares is close to its minimum n * n / 256. Compressed data stays within 2 %.
    if n >= 1024 && squares * 256 < n * n + n * n / 50 + 256 * n {
        return Impression { look: Look::Random, dense: true, wide: false };
    }
    Impression { look: Look::Binary, dense: squares * 256 < n * n + n * n * 2 / 5, wide: false }
}

#[derive(Default)]
struct Letters {
    text: Buffer<u8>,
    runs: Vec<u32>,
}
impl Letters {
    /// Text in UTF-16 as UTF-8, if it is that.
    fn narrow(&mut self, d: &[u8]) -> Option<&[u8]> {
        self.text.resize(wide::narrow_bound(d.len()) + SLACK);
        let size = unsafe { wide::narrow(d, self.text.mut_ptr(), &mut self.runs) };
        (size != 0).then(|| &self.text[..size])
    }
}
thread_local!(static LETTERS: PerThread<Letters> = const { PerThread::new() });

/// First look at up to a few hundred kilobytes, or samples of them, readable `SLACK` bytes past their end, from byte
/// statistics.
pub fn look_at(parts: &[&[u8]]) -> Impression {
    let Some(&d) = parts.first().filter(|d| !d.is_empty()) else { return Impression::default() };
    let h = Histogram::new(parts);
    // In UTF-16, every other byte of a letter is 0 in Latin text, and 3 to 6 in Greek, Cyrillic, Hebrew and Arabic. If it
    // is that, the text it becomes tells what kind it is.
    let other: u64 = [0, 3, 4, 5, 6].iter().map(|&c| u64::from(h.n[c])).sum();
    if other * 5 > h.total {
        let x = PerThread::with(&LETTERS, |letters| {
            letters.narrow(d).map(|text| judge(text, &Histogram::new(&[text]))).filter(|x| x.look.is_text())
        });
        if let Some(x) = x {
            return Impression { wide: true, ..x };
        }
    }
    judge(d, &h)
}

/// Counts the words of a sample of text, at most `words::MOST` bytes, readable `SLACK` bytes past their end.
pub fn count_words(sample: &[u8], x: Impression, words: &mut words::WordCounter) {
    let separators = x.look == Look::Prose;
    if x.wide {
        PerThread::with(&LETTERS, |letters| {
            let text = letters.narrow(sample).unwrap_or(sample);
            unsafe { words.add(text, separators) };
        });
    } else {
        unsafe { words.add(sample, separators) };
    }
}

/// A stretch that is looked at as a whole. Cells do not cross borders of stretches of the survey.
pub struct Cell {
    /// In the group.
    pub offset: u64,
    pub size: u32,
    seen: AtomicU8,
}
impl Cell {
    fn new(offset: u64, size: u64) -> Self {
        Self { offset, size: size as u32, seen: AtomicU8::new(Look::Text as u8) }
    }
    pub fn end(&self) -> u64 {
        self.offset + u64::from(self.size)
    }
    /// What it looked like.
    pub fn seen(&self) -> Impression {
        let v = self.seen.load(Ordering::Relaxed);
        let look = [Look::Prose, Look::Text, Look::Binary, Look::Random][usize::from(v & 3)];
        Impression { look, dense: v & 4 != 0, wide: v & 8 != 0 }
    }
    fn see(&self, x: Impression) {
        self.seen.store(x.look as u8 | u8::from(x.dense) << 2 | u8::from(x.wide) << 3, Ordering::Relaxed);
    }
    pub fn look(&self) -> Look {
        self.seen().look
    }
}

/// First look at all of a group. Stretches are looked at one by one, in any order and from any thread, best while their
/// bytes are still in the cache from being read.
pub struct Survey {
    cells: Vec<Cell>,
    first: Vec<u32>, // of every stretch
    every: u32,
    marks: Vec<OnceLock<Vec<Mark>>>, // of every stretch
    marks_every: u32,
}
/// Eight bytes that are not text, at a place that was chosen by them. If they stand somewhere else as well, they have been chosen
/// there, too.
#[derive(Clone, Copy)]
struct Mark {
    hash: u32,
    /// In the group.
    at: u32,
}
impl Survey {
    pub const STRETCH: usize = 1 << 20;
    /// An eighth of a cell.
    pub const SAMPLE: usize = 8 * 1024;

    /// Cells end where files do, unless files are tiny. A quick survey takes samples, more of them in small groups.
    pub fn new(files: &[FilePart], raw_size: usize, quick: bool) -> Self {
        const { assert!(Self::SAMPLE <= words::MOST) };
        const STRETCH: u64 = Survey::STRETCH as u64;
        let mut cells = Vec::new();
        let (mut open, mut open_size) = (0, 0);
        fn close(cells: &mut Vec<Cell>, open: u64, size: &mut u64) {
            if *size != 0 {
                cells.add(Cell::new(open, *size));
            }
            *size = 0;
        }
        for f in files {
            let (mut at, end) = (f.offset, f.offset + f.size);
            while at < end {
                // [offset, offset + size) lies within one stretch
                let (mut offset, mut size) = (at, end.min((at / STRETCH + 1) * STRETCH) - at);
                at += size;
                if size < CELL / 2 {
                    if open_size != 0 && (open / STRETCH != offset / STRETCH || open + open_size != offset) {
                        close(&mut cells, open, &mut open_size);
                    }
                    if open_size == 0 {
                        open = offset;
                    }
                    open_size += size;
                    if open_size >= CELL {
                        close(&mut cells, open, &mut open_size);
                    }
                    continue;
                }
                close(&mut cells, open, &mut open_size);
                while size != 0 {
                    let mut n = size.min(CELL);
                    if size - n < CELL / 4 {
                        n = size;
                    }
                    cells.add(Cell::new(offset, n));
                    offset += n;
                    size -= n;
                }
            }
        }
        close(&mut cells, open, &mut open_size);
        let begins = |i: usize| cells.partition_point(|c| c.offset < i as u64 * STRETCH) as u32;
        let first = heap::gather((0..=raw_size.div_ceil(Self::STRETCH)).map(begins));
        let some = if raw_size <= 8 << 20 {
            1
        } else if raw_size <= 64 << 20 {
            4
        } else {
            8
        };
        let marks = heap::gather((0..raw_size.div_ceil(Self::STRETCH)).map(|_| OnceLock::new()));
        Self { cells, first, every: if quick { some } else { 1 }, marks, marks_every: if some == 1 { 2 } else { 8 } }
    }
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }
    /// The numbers of those that begin in a stretch.
    pub fn cells_of(&self, stretch: usize) -> core::ops::Range<u32> {
        self.first[stretch]..self.first[stretch + 1]
    }
    /// The samples of a cell as offset in the group and size, at most `SAMPLE` bytes at a time. They are not in the same
    /// place in every cell, so that some of them meet when a long stretch repeats another one.
    pub fn samples(&self, number: u32) -> impl Iterator<Item = (u64, usize)> + '_ {
        self.some_samples(number, self.every)
    }
    fn some_samples(&self, number: u32, every: u32) -> impl Iterator<Item = (u64, usize)> + '_ {
        const SAMPLE: u32 = Survey::SAMPLE as u32;
        let c = &self.cells[number as usize];
        let parts = c.size.div_ceil(SAMPLE);
        let first = (number.wrapping_mul(0x9E37_79B1) >> 29) % every.min(parts);
        (first..parts)
            .step_by(every as usize)
            .map(|k| (c.offset + u64::from(k * SAMPLE), SAMPLE.min(c.size - k * SAMPLE) as usize))
    }
    /// One of so many samples of a cell is looked at: 1, 4 or 8.
    pub fn every(&self) -> u32 {
        self.every
    }
    /// # Safety
    /// `raw` is where the group begins, though only the cells of this stretch have to be there.
    pub unsafe fn look(&self, raw: *const u8, stretch: usize) {
        let part = |at: u64, size| core::slice::from_raw_parts(raw.add(at as usize), size);
        let mut marks = Vec::new();
        for i in self.cells_of(stretch) {
            let c = &self.cells[i as usize];
            let x = if self.every == 1 {
                look_at(&[part(c.offset, c.size as usize)])
            } else {
                let mut parts: [&[u8]; 8] = [&[]; 8];
                let mut count = 0;
                for (at, size) in self.samples(i) {
                    parts[count] = part(at, size);
                    count += 1;
                }
                look_at(&parts[..count])
            };
            c.see(x);
            if !x.look.is_text() {
                for (at, size) in self.some_samples(i, self.marks_every) {
                    mark(part(at, size), at, &mut marks);
                }
            }
        }
        let _ = self.marks[stretch].set(marks);
    }
    /// Bytes of text.
    pub fn text(&self) -> u64 {
        self.cells.iter().filter(|c| c.look().is_text()).map(|c| u64::from(c.size)).sum()
    }
    /// Bytes that look as if they were packed already.
    pub fn random(&self) -> u64 {
        self.cells.iter().filter(|c| c.look() == Look::Random).map(|c| u64::from(c.size)).sum()
    }
    /// The samples of all text for counting words: `every`-th of them, as offset in the group, size and look.
    pub fn text_samples(&self, every: usize) -> Vec<(usize, usize, Impression)> {
        let of_cell = |c: &Cell| {
            let (offset, size, x) = (c.offset as usize, c.size as usize, c.seen());
            (0..size).step_by(Self::SAMPLE).map(move |at| (offset + at, Self::SAMPLE.min(size - at), x))
        };
        heap::gather(self.cells.iter().filter(|c| c.look().is_text()).flat_map(of_cell).step_by(every))
    }
}

/// Lists some places of a sample that lies at `at` in the group, about one in 256.
unsafe fn mark(sample: &[u8], at: u64, marks: &mut Vec<Mark>) {
    let end = sample.len().saturating_sub(7);
    for i in (0..end).step_by(32) {
        let mut found = chosen(sample.as_ptr().add(i));
        if end - i < 32 {
            found &= (1 << (end - i)) - 1;
        }
        while found != 0 {
            let k = i + found.trailing_zeros() as usize;
            found &= found - 1;
            let hash = _mm_crc32_u64(0, load(sample.as_ptr().add(k))) as u32;
            if hash % 4 == 0 {
                marks.add(Mark { hash, at: (at + k as u64) as u32 });
            }
        }
    }
}
/// Which of the marks stand somewhere else in the group as well. Lists of keys, identifiers and checksums look like random data, and samples of
/// them do not show that the same values come again and again.
pub struct Recurring {
    // Positions in the group, sorted: of all marks, and of those that come again.
    all: Vec<u32>,
    again: Vec<u32>,
}
impl Recurring {
    /// What copies fill does not count, and neither do the holes.
    pub fn find(survey: &Survey, live: &LiveMap, pool: &Pool) -> Res<Self> {
        const PARTS: usize = 32;
        #[derive(Clone)]
        struct Stretch {
            /// Sorted by hash, and where every part of them begins.
            marks: Vec<Mark>,
            bounds: [usize; PARTS + 1],
            places: Vec<u32>,
        }
        let nothing = Stretch { marks: Vec::new(), bounds: [0; PARTS + 1], places: Vec::new() };
        let mut stretches = heap::filled(nothing, survey.marks.len());
        pool.each_of(&mut stretches, Priority::Urgent, |i, s| {
            let Some(marks) = survey.marks[i].get().filter(|m| !m.is_empty()) else { return Ok(()) };
            let _span = trace::span("recurring");
            let is_live = |m: &&Mark| live.live_at(u64::from(m.at) + 8) - live.live_at(m.at.into()) == 8;
            s.marks = heap::gather(marks.iter().filter(is_live).copied());
            s.places = heap::gather(s.marks.iter().map(|m| m.at));
            s.marks.sort_unstable_by_key(|m| (m.hash, m.at));
            for p in 0..PARTS {
                s.bounds[p + 1] = s.marks.partition_point(|m| (m.hash >> 27) as usize <= p);
            }
            Ok(())
        })?;
        let mut parts: Vec<Vec<u32>> = heap::filled(Vec::new(), PARTS);
        pool.each_of(&mut parts, Priority::Urgent, |p, again| {
            let _span = trace::span("recurring");
            let of = |s: &Stretch| s.bounds[p]..s.bounds[p + 1];
            let mut marks: Vec<Mark> = heap::list(stretches.iter().map(|s| of(s).len()).sum());
            stretches.iter().for_each(|s| marks.extend_from_slice(&s.marks[of(s)]));
            marks.sort_unstable_by_key(|m| (m.hash, m.at));
            // What repeats itself nearby is a pattern, and shows in any sample. So each counts once within 64 KB.
            let near = |a: &Mark, b: &Mark| a.at >> 16 == b.at >> 16;
            for same in marks.chunk_by(|a, b| a.hash == b.hash).filter(|x| !near(&x[0], &x[x.len() - 1])) {
                again.add_each(same.chunk_by(near).map(|x| x[0].at));
            }
            Ok(())
        })?;
        let mut again = heap::list(parts.iter().map(Vec::len).sum());
        parts.iter().for_each(|x| again.extend_from_slice(x));
        again.sort_unstable();
        let mut all = heap::list(stretches.iter().map(|s| s.places.len()).sum());
        stretches.iter().for_each(|s| all.extend_from_slice(&s.places));
        Ok(Self { all, again })
    }
    /// How many percent of the marks in [begin, end) of the group come again elsewhere. A few of them say nothing.
    pub fn percent(&self, (begin, end): (u64, u64)) -> usize {
        let within = |list: &[u32]| {
            list.partition_point(|x| u64::from(*x) < end) - list.partition_point(|x| u64::from(*x) < begin)
        };
        let again = within(&self.again);
        if again < 8 { 0 } else { again * 100 / within(&self.all) }
    }
}

/// What a sample of binary data shrinks to in the different ways.
#[derive(Clone, Copy, Default, Debug)]
pub struct Trial {
    pub raw: u64,
    pub sorted: u64,
    pub matched: u64,
    /// As numbers; equal to raw when that was not tried.
    pub predicted: u64,
    /// Not worth packing in any way.
    pub hopeless: bool,
}
impl Trial {
    pub fn best(&self) -> u64 {
        self.sorted.min(self.matched).min(self.predicted)
    }
    /// LZ gains more from the full window than sorting does from full blocks, so it wins near-ties. Next to machine code it
    /// always does: programs are full of tables that repeat each other in ways a sample does not show. `sees_all`: that window is all there
    /// is. Then a sample says still less about data that repeats itself so much that hardly anything of it is left.
    pub fn verdict(&self, next_to_code: bool, sees_all: bool) -> Lane {
        let lead = if sees_all && self.matched * 10 < self.raw { 20 } else { 3 };
        if self.predicted * 100 < self.sorted.min(self.matched) * 98 {
            Lane::Samples
        } else if !next_to_code && self.sorted * 100 < self.matched * (100 - lead) {
            Lane::Table
        } else {
            Lane::Code
        }
    }
}
/// Sorting needs a good part of a hundred kilobytes to show what it can do; pictures and sound are known sooner.
pub const TRIAL: usize = 128 * 1024;
pub const SHAPE_TRIAL: usize = 40 * 1024;

#[derive(Default)]
pub struct TrialSpace {
    sort: bwt::Workspace,
    runs: runs::Workspace,
    lz: lz::Workspace,
    samples: samples::Workspace,
    quick: quick::Workspace,
    sample: Buffer<u8>,
    sorted: Buffer<u8>,
    out: Buffer<u8>,
}
impl TrialSpace {
    fn take_sample(&mut self, d: &[u8]) {
        self.sample.resize(d.len() + SLACK);
        self.sample[..d.len()].copy_from_slice(d);
        self.sample[d.len()..].fill(0);
    }
    /// `size` bytes from so many places all over the data, or from its middle, or all of it if it has no more.
    fn take_samples(&mut self, d: &[u8], size: usize, parts: usize) -> usize {
        if d.len() <= size || parts == 1 {
            let n = d.len().min(size);
            self.take_sample(&d[(d.len() - n) / 2..][..n]);
            return n;
        }
        let part = size / parts;
        self.sample.resize(size + SLACK);
        for (k, to) in self.sample[..size].chunks_exact_mut(part).enumerate() {
            let at = (d.len() - part) * k / (parts - 1);
            to.copy_from_slice(&d[at..at + part]);
        }
        self.sample[size..].fill(0);
        size
    }
    /// What the first n bytes of the sample take, sorted.
    fn sort(&mut self, n: usize) -> u64 {
        self.sorted.resize(n + SLACK);
        self.out.resize(runs::bound(n) + SLACK);
        let mut start = [0];
        unsafe {
            bwt::forward(self.sample.ptr(), n, self.sorted.mut_ptr(), &mut start, &mut self.sort);
            or(runs::encode(self.sorted.ptr(), n, self.out.mut_ptr(), &mut self.runs), n) as u64
        }
    }
    /// The same with a fast search for matches; 0: it does not shrink.
    fn find_matches(&mut self, n: usize) -> u64 {
        self.out.resize(lz::bound(n) + SLACK);
        unsafe { lz::encode(self.sample.ptr(), 0, n, &[], lz::Effort::Fast, self.out.mut_ptr(), &mut self.lz) as u64 }
    }
}
const fn or(coded: usize, size: usize) -> usize {
    if coded == 0 || coded > size { size } else { coded }
}

// Single ways, for those who are in a hurry. How many bytes the data takes then, at most as many as there are.

/// Sorted.
pub fn try_sorting(data: &[u8], ws: &mut TrialSpace) -> u64 {
    ws.take_sample(data);
    ws.sort(data.len())
}
/// As numbers.
pub fn try_numbers(data: &[u8], shape: &samples::Shape, ws: &mut TrialSpace) -> u64 {
    // rows of pictures need some rows to learn from, and larger samples are fewer
    let frame = usize::from(shape.width) * usize::from(shape.channels);
    let least = SHAPE_TRIAL * usize::from(shape.width.max(2)) / 2;
    let most = data.len().min((12 * shape.row as usize * frame).clamp(least, 4 * SHAPE_TRIAL));
    let from = (data.len() - most) / 2 / frame * frame;
    code_numbers(&data[from..][..most], shape, ws) * data.len() as u64 / most as u64
}
/// How many bytes all of these take as numbers.
fn code_numbers(data: &[u8], shape: &samples::Shape, ws: &mut TrialSpace) -> u64 {
    let (n, mut shape) = (data.len(), *shape);
    if !shape.settle(data) {
        return n as u64;
    }
    ws.out.resize(samples::bound(n) + SLACK);
    let coded = unsafe { samples::encode(data.as_ptr(), n, &shape, ws.out.mut_ptr(), &mut ws.samples) };
    if coded != 0 { coded as u64 } else { n as u64 }
}
/// With the quick search for matches; for data that is `packed` already the quick codec shows whether anything can be
/// gained.
pub fn try_matches(data: &[u8], packed: bool, ws: &mut TrialSpace) -> u64 {
    let n = data.len();
    ws.take_sample(data);
    ws.out.resize(lz::bound(n).max(quick::bound(n)) + SLACK);
    let (sample, out) = (ws.sample.ptr(), ws.out.mut_ptr());
    let coded = unsafe {
        if packed {
            quick::encode(sample, n, out, &mut ws.quick)
        } else {
            lz::encode(sample, 0, n, &[], lz::Effort::Quick, out, &mut ws.lz)
        }
    };
    or(coded, n) as u64
}

/// Whether samples that were only guessed at stand a trial against LZ. Debug information and many tables look like samples of three or four bytes at first,
/// and a piece that has a shape goes its own way from there on. `sample`: from many places, because there may only be a table in the
/// middle of something else. `sees_all`: with all other data in one window LZ makes far more of what repeats itself than can be seen here,
/// so where it finds a good deal already, numbers have to be clearly better.
pub fn stand_a_trial(sample: &[u8], shape: &samples::Shape, sees_all: bool, ws: &mut TrialSpace) -> bool {
    let (matched, predicted) = (try_matches(sample, false, ws), code_numbers(sample, shape, ws));
    let most = if sees_all && matched * 2 < sample.len() as u64 { 80 } else { 97 };
    predicted * 100 < matched * most
}

/// The trial searches the fast way, which leaves some percent behind.
const fn as_with(effort: lz::Effort, coded: u64) -> u64 {
    coded * if matches!(effort, lz::Effort::Normal) { 90 } else { 88 } / 100
}
/// Of numbers that hardly shrink this way even the best search cannot make much more.
fn numbers_as_with(effort: lz::Effort, coded: u64, size: u64) -> u64 {
    let most = as_with(effort, coded);
    most + (coded - most) * (2 * coded).saturating_sub(size) / size.max(1)
}
/// Tries text sorted and with LZ: `size` bytes of it, from as many places as there are `parts`, because a piece can hold files that
/// have little in common. Returns what is left of a byte in both ways.
pub fn try_text(data: &[u8], size: usize, parts: usize, effort: lz::Effort, ws: &mut TrialSpace) -> [f32; 2] {
    let n = ws.take_samples(data, size, parts);
    let (sorted, coded) = (ws.sort(n), ws.find_matches(n));
    let matched = if coded != 0 { as_with(effort, coded) } else { n as u64 };
    [sorted, matched].map(|x| x as f32 / n.max(1) as f32)
}

/// Tries `most` bytes from the middle of `data`. `shape` is none unless the data looks like numbers. `effort`: with which LZ
/// will work if it is chosen.
pub fn try_middle(
    data: &[u8], most: usize, shape: Option<&samples::Shape>, effort: lz::Effort, ws: &mut TrialSpace,
) -> Trial {
    let size = data.len().min(most);
    let middle = &data[(data.len() - size) / 2..][..size];
    let n = size as u64;
    let mut t = Trial { raw: n, sorted: try_sorting(middle, ws), matched: n, predicted: n, hopeless: false };
    let coded = ws.find_matches(size);
    if coded != 0 {
        t.matched =
            if shape.is_some() { numbers_as_with(effort, coded.min(n), n) } else { as_with(effort, coded).min(n) };
    }
    if let Some(shape) = shape {
        t.predicted = try_numbers(data, shape, ws) * n / data.len() as u64;
    }
    t.hopeless = t.sorted.min(if coded != 0 { coded } else { n }).min(t.predicted) * 100 > n * 98;
    t
}

#[cfg(test)]
mod tests {
    use super::super::index::Repeat;
    use super::*;

    fn random(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed;
        let next = || {
            x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let z = (x ^ x >> 30).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            (z ^ z >> 27) >> 24
        };
        core::iter::repeat_with(next).flat_map(|x| (x as u32).to_le_bytes()).take(n).collect()
    }

    #[test]
    fn what_comes_again() {
        const M: usize = 1 << 20;
        // random, a list of 4,096 values, the first random bytes again
        let values = random(4096 * 16, 2);
        let numbers = random(2 * M / 4, 3);
        let list = numbers.as_chunks::<2>().0.iter().take(2 * M / 16).flat_map(|n| {
            let at = usize::from(u16::from_le_bytes(*n)) % 4096 * 16;
            values[at..at + 16].iter().copied()
        });
        let first = random(2 * M, 1);
        let mut all: Vec<u8> = first.iter().copied().chain(list).chain(first.iter().copied()).collect();
        let size = all.len();
        assert_eq!(size, 6 * M);
        all.resize(size + SLACK, 0);
        let pool = Pool::new(3).unwrap();
        for quick in [false, true] {
            let survey = Survey::new(&[FilePart { offset: 0, size: size as u64, file_offset: 0 }], size, quick);
            (0..size / Survey::STRETCH).for_each(|i| unsafe { survey.look(all.as_ptr(), i) });
            let m = M as u64;
            let copied = Repeat { to: 4 * m, from: 0, size: 2 * m };
            for (copies, again) in [(&[][..], true), (&[copied][..], false)] {
                let found = Recurring::find(&survey, &LiveMap::new(copies, size as u64), &pool).unwrap();
                let percent = [0, 1, 2].map(|i| found.percent((2 * i * m, 2 * (i + 1) * m)));
                assert!((45..60).contains(&percent[1]), "the list: {percent:?}");
                // half of the samples are taken in both, and what a copy fills is not there
                for x in [percent[0], percent[2]] {
                    assert!(if again { (40..60).contains(&x) } else { x == 0 }, "{percent:?}");
                }
            }
        }
    }

    #[test]
    fn samples_from_everywhere() {
        let data: Vec<u8> = (0..1000u32).flat_map(|i| [(i / 100) as u8; 100]).collect();
        let mut ws = TrialSpace::default();
        assert_eq!(ws.take_samples(&data, 1000, 10), 1000);
        // the first and the last bytes are among them, and all parts come from other places
        assert_eq!(ws.sample[..100], data[..100]);
        assert_eq!(ws.sample[900..1000], data[99_900..]);
        let parts: Vec<u8> = ws.sample[..1000].chunks(100).map(|x| x[50]).collect();
        assert_eq!(parts, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
        assert!(ws.sample[1000..].iter().all(|b| *b == 0));
        assert_eq!(ws.take_samples(&data[..700], 1000, 10), 700);
        assert_eq!(ws.sample[..700], data[..700]);
        assert_eq!(ws.take_samples(&data, 1000, 1), 1000);
        assert_eq!(ws.sample[..1000], data[49_500..50_500]);
        // half of it is random, which the middle does not show
        let mut mixed = vec![b' '; 300_000];
        mixed[..100_000].copy_from_slice(&random(100_000, 1));
        mixed[250_000..].copy_from_slice(&random(50_000, 2));
        for left in try_text(&mixed, 64_000, 16, lz::Effort::Fast, &mut ws) {
            assert!((0.4..0.6).contains(&left), "{left}");
        }
    }
}
