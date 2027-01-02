//! Tells what kind of data something is, to pick the way it is compressed.
use crate::base::simd::*;
use core::ops::Range;
use core::sync::atomic::{AtomicU8, Ordering};
use std::collections::HashSet;
use std::sync::OnceLock;

use super::group::FilePart;
use super::index::{Lane, LiveMap};
use super::repeats::chosen;
use super::sounds::LEAST_DOTS;
use crate::base::hash::hash_bytes;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::memory::stage;
use crate::base::per_thread::PerThread;
use crate::base::pool::{Pool, Priority};
use crate::base::{Buffer, Res, SLACK, load, trace};
use crate::codec::lines::Lines;
use crate::codec::text::{wide, words};
use crate::codec::{bwt, columns, lz, mix, quick, runs, samples, weighed};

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
    /// The same for a stretch with nothing but zeros.
    pub fn is_blank(&self, stretch: usize) {
        static ZEROS: OnceLock<Impression> = OnceLock::new();
        let x = *ZEROS.get_or_init(|| look_at(&[&[0; Self::SAMPLE]]));
        self.cells_of(stretch).for_each(|i| self.cells[i as usize].see(x));
        let _ = self.marks[stretch].set(Vec::new());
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
    again: Vec<Again>,
}
#[derive(Clone, Copy)]
struct Again {
    at: u32,
    /// How many hundredths of such marks need not be stored again: all but the first one.
    saved: u8,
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
        let mut parts: Vec<Vec<Again>> = heap::filled(Vec::new(), PARTS);
        pool.each_of(&mut parts, Priority::Urgent, |p, again| {
            let _span = trace::span("recurring");
            let of = |s: &Stretch| s.bounds[p]..s.bounds[p + 1];
            let mut marks: Vec<Mark> = heap::list(stretches.iter().map(|s| of(s).len()).sum());
            stretches.iter().for_each(|s| marks.extend_from_slice(&s.marks[of(s)]));
            marks.sort_unstable_by_key(|m| (m.hash, m.at));
            // What repeats itself nearby is a pattern, and shows in any sample. So each counts once within 64 KB.
            let near = |a: &Mark, b: &Mark| a.at >> 16 == b.at >> 16;
            for same in marks.chunk_by(|a, b| a.hash == b.hash).filter(|x| !near(&x[0], &x[x.len() - 1])) {
                let places = same.chunk_by(near).count();
                let saved = (100 - 100 / places.min(100)) as u8;
                again.add_each(same.chunk_by(near).map(|x| Again { at: x[0].at, saved }));
            }
            Ok(())
        })?;
        let mut again = heap::list(parts.iter().map(Vec::len).sum());
        parts.iter().for_each(|x| again.extend_from_slice(x));
        again.sort_unstable_by_key(|x| x.at);
        let mut all = heap::list(stretches.iter().map(|s| s.places.len()).sum());
        stretches.iter().for_each(|s| all.extend_from_slice(&s.places));
        Ok(Self { all, again })
    }
    /// How many percent of the marks in [begin, end) of the group come again elsewhere. A few of them say nothing.
    pub fn percent(&self, (begin, end): (u64, u64)) -> usize {
        let again = self.again_in((begin, end)).len();
        if again < 8 { 0 } else { again * 100 / self.marks_in((begin, end)) }
    }
    fn marks_in(&self, (begin, end): (u64, u64)) -> usize {
        self.all.partition_point(|x| u64::from(*x) < end) - self.all.partition_point(|x| u64::from(*x) < begin)
    }
    fn again_in(&self, (begin, end): (u64, u64)) -> &[Again] {
        let before = |to: u64| self.again.partition_point(|x| u64::from(x.at) < to);
        &self.again[before(begin)..before(end)]
    }
    /// How many percent of [begin, end) need not be stored again if everything that comes again is found, however far away it is.
    pub fn saved(&self, range: (u64, u64)) -> usize {
        let again = self.again_in(range);
        let all: usize = again.iter().map(|x| usize::from(x.saved)).sum();
        if again.len() < 8 { 0 } else { all / self.marks_in(range) }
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
    /// See `needs_strong_coding()`.
    pub needs_strong: bool,
}
impl Trial {
    pub fn best(&self) -> u64 {
        self.sorted.min(self.matched).min(self.predicted)
    }
    /// Whether something that looks like a table is better off as one, if that is clear. What repeats itself in a sample does so all the more in everything there is, unlike
    /// what was measured: the more LZ finds there already, the less a sample says about what it is going to find. `saved`: see `Recurring`; nothing if the other ways do not
    /// see that far.
    pub fn is_table(&self, saved: usize) -> Option<bool> {
        let enough = match self.matched * 100 / self.raw.max(1) {
            0..25 => 60,
            25..50 => 80,
            _ => 95,
        };
        let others = self.matched.min(self.sorted);
        // Tables in several versions, and those whose rows come again, lose half as much again as the marks say.
        let of_all = others * 200u64.saturating_sub(saved as u64 * 3) / 200;
        if self.predicted * 100 >= of_all * 105 {
            Some(false)
        } else if self.predicted * 100 < others * enough && self.predicted * 100 < of_all * 95 {
            Some(true)
        } else {
            None
        }
    }
    /// LZ gains more from the full window than sorting does from full blocks, so it wins near-ties. Next to machine code it
    /// always does: programs are full of tables that repeat each other in ways a sample does not show. `sees_all`: that window is all there
    /// is. Then a sample says still less about data that repeats itself so much that hardly anything of it is left.
    pub fn verdict(&self, next_to_code: bool, sees_all: bool) -> Lane {
        // in thousandths
        let lead = match sees_all {
            true if self.matched * 10 < self.raw => 200,
            true => 30,
            false => 39,
        };
        if self.predicted * 100 < self.sorted.min(self.matched) * 98 {
            Lane::Samples
        } else if !next_to_code && self.sorted * 1000 < self.matched * (1000 - lead) {
            Lane::Table
        } else {
            Lane::Code
        }
    }
}
/// Sorting needs a good part of a hundred kilobytes to show what it can do; pictures and sound are known sooner.
pub const TRIAL: usize = 128 * 1024;
pub const SHAPE_TRIAL: usize = 40 * 1024;
/// For sound that LZ seems to do better, in parts from all over it.
const SOUND_TRIAL: usize = 256 * 1024;
/// If two ways are close to each other and there is time: so much, from so many places.
pub const CLOSE_TRIAL: usize = 512 * 1024;
const CLOSE_PARTS: usize = 16;

/// What is tried. The memory for each way of doing it is only there while that lasts: in an arena, all of them use the same.
#[derive(Default)]
pub struct TrialSpace {
    sample: Buffer<u8>,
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
    fn sort(&self, n: usize) -> u64 {
        self.sort_and(n, false)[0]
    }
    /// The same, and with `weighs` also what the coder for those who have the time makes of it, if that is less.
    fn sort_and(&self, n: usize, weighs: bool) -> [u64; 2] {
        let _stage = unsafe { stage() };
        let mut sorted = Buffer::<u8>::with_size(n + SLACK);
        let mut start = [0];
        unsafe { bwt::forward(self.sample.ptr(), n, sorted.mut_ptr(), &mut start, &mut bwt::Workspace::default()) };
        let mut out = Buffer::<u8>::with_size(runs::bound(n) + SLACK);
        let quick = or(unsafe { runs::encode(sorted.ptr(), n, out.mut_ptr(), &mut runs::Workspace::default()) }, n);
        let mut best = quick;
        if weighs {
            let space = &mut weighed::Workspace::default();
            best = or(unsafe { weighed::encode(sorted.ptr(), n, out.mut_ptr(), space) }, n).min(quick);
        }
        [quick as u64, best as u64]
    }
    /// The same with a search for matches; 0: it does not shrink.
    fn find_matches(&self, n: usize, of: lz::Contents, effort: lz::Effort) -> u64 {
        let _stage = unsafe { stage() };
        let mut out = Buffer::<u8>::with_size(lz::bound(n) + SLACK);
        unsafe {
            lz::encode(self.sample.ptr(), 0, n, of, &[], effort, out.mut_ptr(), &mut lz::Workspace::default()) as u64
        }
    }
    /// The same with the quick codec.
    fn pack_quickly(&self, n: usize) -> u64 {
        let _stage = unsafe { stage() };
        let mut out = Buffer::<u8>::with_size(quick::bound(n) + SLACK);
        unsafe { quick::encode(self.sample.ptr(), n, out.mut_ptr(), &mut quick::Workspace::default()) as u64 }
    }
    /// The same foretold by many contexts.
    fn mix(&self, n: usize) -> u64 {
        let _stage = unsafe { stage() };
        let mut out = Buffer::<u8>::with_size(n + SLACK);
        or(unsafe { mix::encode(self.sample.ptr(), n, out.mut_ptr(), &mut mix::Workspace::default()) }, n) as u64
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
/// How the numbers lie that something could consist of.
#[derive(Clone, Copy)]
pub enum Numbers<'a> {
    Samples(&'a samples::Shape),
    /// Seen from so many bytes in front of the data.
    Table(&'a columns::Layout, usize),
}
/// What of a table takes column by column, from its middle. `at`: how much lies in front of `data`.
fn code_table(data: &[u8], layout: &columns::Layout, at: usize) -> u64 {
    let _stage = unsafe { stage() };
    let coded = unsafe { columns::encode(data, &layout.moved(at as i64), &mut columns::Workspace::default()) };
    coded.map_or(data.len(), |x| x.len()) as u64
}
/// Tables that are going to share a block of the quick codec. That sees what they have in common, which may be nearly everything if they are versions of each other.
pub struct Neighbours {
    all: Buffer<u8>,
    size: usize,
    /// How many bytes they take as tables.
    apart: u64,
}
impl Neighbours {
    pub const MOST: usize = quick::MAX_BLOCK;
    pub fn new() -> Self {
        Self { all: Buffer::with_size(Self::MOST + SLACK), size: 0, apart: 0 }
    }
    pub fn has_room_for(&self, size: usize) -> bool {
        self.size + size <= Self::MOST
    }
    pub fn add(&mut self, data: &[u8], table: Option<(&columns::Layout, usize)>) {
        self.all[self.size..][..data.len()].copy_from_slice(data);
        self.size += data.len();
        self.apart += table.map_or(data.len() as u64, |(layout, at)| code_table(data, layout, at));
    }
    pub fn are_tables(mut self) -> bool {
        self.all[self.size..].fill(0);
        let _stage = unsafe { stage() };
        let mut out = Buffer::<u8>::with_size(quick::bound(self.size) + SLACK);
        let mut ws = quick::Workspace::default();
        let coded = unsafe { quick::encode(self.all.ptr(), self.size, out.mut_ptr(), &mut ws) };
        self.apart * 100 < or(coded, self.size) as u64 * 97
    }
}
/// Whether a table is better off as one, if a small sample has not told: this one is larger. `before`: what the small one has said.
pub fn is_table_in_more(
    before: &Trial, data: &[u8], (layout, at): (&columns::Layout, usize), effort: lz::Effort, ws: &mut TrialSpace,
) -> bool {
    // half of that is enough where time counts
    let n = data.len().min(if effort == lz::Effort::Normal { CLOSE_TRIAL / 2 } else { CLOSE_TRIAL });
    let from = (data.len() - n) / 2;
    let some = &data[from..][..n];
    let predicted = code_table(some, layout, at + from);
    let of = lz::Contents::Other;
    let sorted = try_sorting(some, ws);
    let matched = match effort {
        lz::Effort::Quick => try_matches(some, false, ws),
        _ => as_with(effort, or(ws.find_matches(n, of, lz::Effort::Fast) as usize, n) as u64, n as u64, of),
    };
    // What has gained from there being more is going to gain more.
    let goes_on = |now: u64, before_that: u64| {
        let expected = before_that * n as u64 / before.raw;
        if now * 100 < expected * 95 { now * now / expected * now / expected } else { now }
    };
    predicted * 100 < goes_on(sorted, before.sorted).min(goes_on(matched, before.matched)) * 97
}
/// As numbers. `whole`: tries all of it.
pub fn try_numbers(data: &[u8], numbers: Numbers, whole: bool) -> u64 {
    let shape = match numbers {
        Numbers::Samples(shape) if whole => return code_numbers(data, shape),
        Numbers::Table(layout, at) if whole => return code_table(data, layout, at),
        Numbers::Samples(shape) => shape,
        Numbers::Table(layout, at) => {
            let most = data.len().min(TRIAL);
            let from = (data.len() - most) / 2;
            return code_table(&data[from..][..most], layout, at + from) * data.len() as u64 / most as u64;
        }
    };
    // rows of pictures need some rows to learn from, and larger samples are fewer
    let frame = usize::from(shape.width) * usize::from(shape.channels);
    let least = SHAPE_TRIAL * usize::from(shape.width.max(2)) / 2;
    let most = data.len().min((12 * shape.row as usize * frame).clamp(least, 4 * SHAPE_TRIAL));
    let from = (data.len() - most) / 2 / frame * frame;
    code_numbers(&data[from..][..most], shape) * data.len() as u64 / most as u64
}
/// How many bytes all of these take as numbers.
fn code_numbers(data: &[u8], shape: &samples::Shape) -> u64 {
    let (n, mut shape) = (data.len(), *shape);
    if !shape.settle(data) {
        return n as u64;
    }
    let _stage = unsafe { stage() };
    let mut out = Buffer::<u8>::with_size(samples::bound(n) + SLACK);
    let coded = unsafe { samples::encode(data.as_ptr(), n, &shape, out.mut_ptr(), &mut samples::Workspace::default()) };
    if coded != 0 { coded as u64 } else { n as u64 }
}
/// With the quick search for matches; for data that is `packed` already the quick codec shows whether anything can be
/// gained.
pub fn try_matches(data: &[u8], packed: bool, ws: &mut TrialSpace) -> u64 {
    let n = data.len();
    ws.take_sample(data);
    let of = lz::Contents::Other;
    let coded =
        if packed { ws.pack_quickly(n) } else { as_in_all(ws.find_matches(n, of, lz::Effort::Quick), n as u64, of) };
    or(coded as usize, n) as u64
}

/// Of data that hardly shrinks: whether LZ gets clearly more out of it than the quick codec does. Photographs and what is packed already are not worth the time, but floating-point numbers are:
/// for them it counts at which place in a number a byte stands, and only LZ looks at that. `coded`, `packed`: what `try_matches()` says and has been told.
pub fn needs_strong_coding(data: &[u8], packed: bool, coded: u64, ws: &mut TrialSpace) -> bool {
    let n = data.len() as u64;
    if coded * 10 <= n * 9 || coded * 100 > n * 98 {
        return false;
    }
    let (quick, strong) = if packed {
        // that is slow, so half of it has to do
        let some = &data[data.len() / 4..][..data.len() / 2];
        ws.take_sample(some);
        let (size, of) = (some.len() as u64, lz::Contents::Other);
        (coded, as_in_all(ws.find_matches(some.len(), of, lz::Effort::Quick), size, of) * n / size.max(1))
    } else {
        ws.take_sample(data);
        (ws.pack_quickly(data.len()), coded)
    };
    strong * 100 < quick * 97
}

/// A picture whose lines may lose their filters: its content as it is, and as `lines::undo()` has left it.
pub struct Undone<'a> {
    pub content: &'a [u8],
    pub undone: &'a [u8],
    pub lines: Lines,
}
impl Undone<'_> {
    /// Some lines of it: as they are, their filters, and their dots.
    fn part(&self, lines: Range<usize>) -> [&[u8]; 3] {
        let (l, n) = (&self.lines, lines.len());
        let dots = l.count + lines.start * l.size;
        [
            &self.content[lines.start * (l.size + 1)..][..n * (l.size + 1)],
            &self.undone[lines],
            &self.undone[dots..][..n * l.size],
        ]
    }
}
/// Pictures that have no more than this together get one answer ...
pub const PARTY_OF_PICTURES: usize = 1 << 20;
/// ... for which so much of them is tried.
const TRIED_OF_PARTY: usize = 256 << 10;
/// Whether neighbouring pictures take less without the filters of their lines. All of them together, as there are often variants of the same picture, and
/// LZ only finds what they have in common if either all of them have lost their filters or none. Of larger ones it is the middle.
pub fn is_better_without_filters(party: &[Undone], ws: &mut TrialSpace) -> bool {
    let (mut together, mut others): (Vec<u8>, Vec<u8>) = (heap::list(TRIED_OF_PARTY), heap::list(TRIED_OF_PARTY));
    let mut numbers = 0;
    let share = TRIED_OF_PARTY / party.len();
    let mut seen: HashSet<u64> = HashSet::new();
    for p in party {
        // the same one again is a copy, whatever it looks like
        seen.make_room();
        if !seen.insert(hash_bytes(p.content)) {
            continue;
        }
        let l = &p.lines;
        let count = l.count.min((share / (l.size + 1)).max(1));
        let first = (l.count - count) / 2;
        let [as_it_is, filters, dots] = p.part(first..first + count);
        together.add_all(as_it_is);
        others.add_all(filters);
        // the dots go where they are going to go later
        let (n, shape) = (dots.len() as u64, l.shape());
        if shape.valid() && (l.count * l.size) as u64 >= LEAST_DOTS {
            ws.take_sample(dots);
            let matched = ws.find_matches(dots.len(), lz::Contents::Other, lz::Effort::Fast);
            let matched = numbers_as_with(lz::Effort::Thorough, if matched == 0 { n } else { matched.min(n) }, n);
            let predicted = code_numbers(dots, &shape);
            if predicted * 100 < matched * 98 {
                numbers += predicted;
                continue;
            }
        }
        others.add_all(dots);
    }
    let [as_they_are, others] = [together, others].map(|b| {
        ws.take_sample(&b);
        or(ws.find_matches(b.len(), lz::Contents::Other, lz::Effort::Normal) as usize, b.len()) as u64
    });
    // In the archive LZ knows a lot more that such a picture can have something in common with, and the models for samples do not. So only a clear gain is one.
    (numbers + others) * 100 < as_they_are * 97
}

/// Whether samples that were only guessed at stand a trial against LZ. Debug information and many tables look like samples of three or four bytes at first,
/// and a piece that has a shape goes its own way from there on. `sample`: from many places, because there may only be a table in the
/// middle of something else. `sees_all`: with all other data in one window LZ makes far more of what repeats itself than can be seen here,
/// so where it finds a good deal already, numbers have to be clearly better.
pub fn stand_a_trial(sample: &[u8], shape: &samples::Shape, sees_all: bool, ws: &mut TrialSpace) -> bool {
    let (matched, predicted) = (try_matches(sample, false, ws), code_numbers(sample, shape));
    let most = if sees_all && matched * 2 < sample.len() as u64 { 80 } else { 97 };
    predicted * 100 < matched * most
}

/// The models of LZ get to know what they code sooner than others do, so a small sample makes it look better than it is for all there is.
const fn as_in_all(coded: u64, size: u64, of: lz::Contents) -> u64 {
    let ahead = match (of, size >> 10) {
        (lz::Contents::Other, _) => 9,
        (_, 0..64) => 24,
        (_, 64..256) => 19,
        (_, 256..768) => 11,
        _ => 7,
    };
    coded * (1000 + ahead) / 1000
}
/// What the search that is going to be used would make of a sample of `size` bytes: that of the trial is the fast one, which leaves some percent behind.
const fn as_with(effort: lz::Effort, coded: u64, size: u64, of: lz::Contents) -> u64 {
    as_in_all(coded * if matches!(effort, lz::Effort::Normal) { 90 } else { 88 } / 100, size, of)
}
/// Of numbers that hardly shrink this way even the best search cannot make much more.
fn numbers_as_with(effort: lz::Effort, coded: u64, size: u64) -> u64 {
    let most = as_with(effort, coded, size, lz::Contents::Other);
    most + (coded - most) * (2 * coded).saturating_sub(size) / size.max(1)
}
/// Tries text sorted, with LZ and, if somebody has the time (`mixes`), foretold by many contexts: `size` bytes of it, from as many places as there are
/// `parts`, because a piece can hold files that have little in common. Returns what is left of a byte in each way, and sorted without taking the time to weigh.
pub fn try_text(
    data: &[u8], size: usize, parts: usize, effort: lz::Effort, mixes: bool, ws: &mut TrialSpace,
) -> [f32; 4] {
    let n = ws.take_samples(data, size, parts);
    let [quick, sorted] = ws.sort_and(n, mixes);
    let coded = ws.find_matches(n, lz::Contents::Text, lz::Effort::Fast);
    let matched = if coded != 0 { as_with(effort, coded, n as u64, lz::Contents::Text) } else { n as u64 };
    let mixed = if mixes { ws.mix(n) } else { n as u64 };
    [sorted, matched, mixed, quick].map(|x| x as f32 / n.max(1) as f32)
}

/// Tries `most` bytes of `data`, or all of it. `numbers` is none unless it looks like some. `effort`: with which LZ
/// will work if it is chosen. `alone`: all that is decided about comes from the same file.
pub fn try_middle(
    data: &[u8], most: usize, numbers: Option<Numbers>, effort: lz::Effort, alone: bool, ws: &mut TrialSpace,
) -> Trial {
    // The normal search tries small parts of a file, whose middle may be unlike the rest. The best one tries more anyway.
    let (whole, is_part) = (most == usize::MAX, data.len() / 2 >= most);
    let places = if effort == lz::Effort::Normal && numbers.is_none() && is_part { 4 } else { 1 };
    let size = ws.take_samples(data, most, places);
    let n = size as u64;
    let mut t = Trial { raw: n, sorted: ws.sort(size), matched: n, predicted: n, hopeless: false, needs_strong: false };
    let mut coded = ws.find_matches(size, lz::Contents::Other, lz::Effort::Fast);
    // Sorting gains more from more data than a search for matches does. Where it is not far behind in so little, some more from all over the piece shows who is ahead
    // in the end: tables of a database went the wrong way without that, which cost 15 %. Where files follow each other, or the search finds clearly more in more
    // data, it is going to find still more in all there is, and no sample says how much.
    let of = lz::Contents::Other;
    let is_close = coded != 0 && t.sorted * 100 < as_with(effort, coded, n, of) * 112;
    if alone && numbers.is_none() && is_close && is_part {
        let most = if effort == lz::Effort::Thorough { CLOSE_TRIAL } else { CLOSE_TRIAL / 2 };
        let more = ws.take_samples(data, most, CLOSE_PARTS);
        let of_size = |coded: u64| if coded == 0 { n } else { coded * n / more as u64 };
        let (sorted, matched) = (ws.sort(more), ws.find_matches(more, lz::Contents::Other, lz::Effort::Fast));
        let (sorted, matched) = (of_size(sorted), of_size(matched));
        if sorted * 100 < as_with(effort, matched, n, of) * 95 && matched * 100 > coded * 90 {
            (t.sorted, coded) = (sorted, matched);
        }
    }
    if coded != 0 {
        t.matched = if whole || matches!(numbers, Some(Numbers::Samples(_))) {
            numbers_as_with(effort, coded.min(n), n)
        } else {
            as_with(effort, coded, n, of).min(n)
        };
    }
    if let Some(numbers) = numbers {
        t.predicted = try_numbers(data, numbers, whole) * n / data.len() as u64;
    }
    t.hopeless = t.sorted.min(if coded != 0 { coded } else { n }).min(t.predicted) * 100 > n * 98;
    t
}

/// Tries samples from all over the piece, for sound that seems to compress better another way: its middle says little about the rest.
pub fn try_sound(data: &[u8], shape: &samples::Shape, effort: lz::Effort, ws: &mut TrialSpace) -> Trial {
    let parts = if data.len() > SOUND_TRIAL { 16 } else { 1 };
    let part = data.len().min(SOUND_TRIAL) / parts;
    let (mut coded, mut predicted) = (0, 0);
    for k in 0..parts {
        let at = (data.len() - part) * k / (parts - 1).max(1);
        let bytes = &data[at..at + part];
        ws.take_sample(bytes);
        coded += or(ws.find_matches(part, lz::Contents::Other, lz::Effort::Fast) as usize, part) as u64;
        predicted += code_numbers(bytes, &shape.moved(at));
    }
    let raw = (part * parts) as u64;
    let hopeless = coded.min(predicted) * 100 > raw * 98;
    Trial { raw, sorted: raw, matched: numbers_as_with(effort, coded, raw), predicted, hopeless, needs_strong: false }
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
                // of two copies one has to be stored, but hardly anything of what stands in twenty places
                let saved = [0, 1, 2].map(|i| found.saved((2 * i * m, 2 * (i + 1) * m)));
                assert!(saved[1] <= percent[1] && saved[1] * 10 > percent[1] * 9, "{saved:?} of {percent:?}");
                assert!([0, 2].iter().all(|&i| saved[i].abs_diff(percent[i] / 2) <= 1), "{saved:?} of {percent:?}");
            }
        }
    }

    #[test]
    fn tables_or_not() {
        let trial = |matched, predicted| Trial {
            raw: 1000,
            sorted: 900,
            matched,
            predicted,
            hopeless: false,
            needs_strong: false,
        };
        let all = |matched, saved, predicted: [u64; 3]| predicted.map(|x| trial(matched, x).is_table(saved));
        const CLEAR_OPEN_NOT: [Option<bool>; 3] = [Some(true), None, Some(false)];
        assert_eq!(all(500, 0, [470, 500, 530]), CLEAR_OPEN_NOT);
        // the more LZ finds in a sample already, the clearer it has to be
        assert_eq!(all(400, 0, [310, 330, 420]), CLEAR_OPEN_NOT);
        assert_eq!(all(200, 0, [110, 130, 210]), CLEAR_OPEN_NOT);
        // LZ would leave a quarter of it if it sees everything, and nothing in the end
        assert_eq!(all(500, 50, [110, 125, 135]), CLEAR_OPEN_NOT);
        assert_eq!(all(500, 70, [1, 100, 470]), [Some(false); 3]);
    }

    /// A smooth picture with some noise is better off without filters. Lines that repeat others only do that as long as nobody touches their filters.
    #[test]
    fn lines_with_and_without_filters() {
        let l = Lines { count: 120, size: 900, step: 3 };
        let noise = random(l.whole(), 5);
        let dot = |y: usize, x: usize| ((x / 9 + y + x % 3 * 50) as u8).wrapping_add(noise[y * l.size + x] % 7);
        let dots = (0..l.count).flat_map(|y| (0..l.size).map(move |x| (y, x))).map(|(y, x)| dot(y, x));
        let smooth: Vec<u8> = (0..l.count).map(|y| 1 + (y % 4) as u8).chain(dots).collect();
        // what the filter has left of every line is the same, whatever lies above
        let line: Vec<u8> = [4].into_iter().chain(random(l.size, 6)).collect();
        let again = line.repeat(l.count);
        let mut ws = TrialSpace::default();
        for is_smooth in [true, false] {
            let (mut content, mut undone) = (again.clone(), smooth.clone());
            if is_smooth {
                assert!(crate::codec::lines::redo(&undone, &l, 0..l.count, &mut content));
            } else {
                assert!(crate::codec::lines::undo(&content, &l, &mut undone));
            }
            let one = || Undone { content: &content, undone: &undone, lines: l };
            assert_eq!(is_better_without_filters(&[one()], &mut ws), is_smooth);
            assert_eq!(is_better_without_filters(&[one(), one(), one()], &mut ws), is_smooth);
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
        for left in try_text(&mixed, 64_000, 16, lz::Effort::Fast, true, &mut ws) {
            assert!((0.4..0.6).contains(&left), "{left}");
        }
    }
}
