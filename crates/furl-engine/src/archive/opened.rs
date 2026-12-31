//! What is packed already inside of files: members of ZIP files and of everything that is made like them, GZIP, and streams of zlib in
//! programs, documents and pictures, and pictures in GIF files. The same for bytes that stand there as letters. Nothing can be done with that as it is. So its content comes into the group as well, where it
//! is packed like any other file, or copied from one that has it already, and the packed bytes are made of it again in the end.
//!
//! What to open and how never depends on the number of threads or on time.
use crate::base::simd::*;
use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::classify::{PARTY_OF_PICTURES, TrialSpace, Undone, is_better_without_filters, try_matches, try_sorting};
use super::earlier::{Knife, Piece};
use super::group::{FilePart, RawBytes};
use super::index::{BETWEEN, MOST_CONTENT, Picture, Remake, Repeat};
use super::older::NewPrint;
use crate::base::hash::hash_bytes;
use crate::base::heap::{self, Roomy};
use crate::base::memory::Stock;
use crate::base::pool::{Pool, Priority, lock};
use crate::base::{Apart, Buffer, Res, load, trace};
use crate::codec::lines::{self, Lines, MOST_STEP};
use crate::codec::replay::letters::{self, Inner, Run};
use crate::codec::replay::{self, Effort, Rest, Unit, gif};

/// Content that is made and unmade at a time. Larger units take fewer notes, smaller ones more threads.
const UNIT: u64 = 1 << 20;
/// With packers that look for long, a single thread is busy with a megabyte while all others have nothing left to do.
const SMALL_UNIT: u64 = 256 << 10;
/// What is packed to less than this is not worth the trouble.
const LEAST: u64 = 96;
/// Notes that take more than this part of what they stand for are only worth it if the content is what the packer has seen.
const LONG_NOTES: u64 = 12;
/// So much content is followed to find out about that. What PostgreSQL puts in between mostly breaks a stream off long before.
const FAR: u64 = 64 << 20;
/// In place of the manner of a packer: nobody knows what it does.
const STRANGE: usize = usize::MAX;

/// Something in a file that can be made again.
enum Kind {
    /// A stream of DEFLATE.
    Packed,
    /// A picture of a GIF file.
    Gif,
    /// Bytes that stand there as letters: which of these texts.
    Letters(usize),
}
/// Bytes that a file has as letters. What is packed in there is looked for as if they were a file, too.
struct Text {
    file: usize,
    run: Run,
    bytes: Vec<u8>,
}
/// What becomes of them when it is known which of the streams in there can be made again.
struct Joined {
    notes: Vec<u8>,
    /// Sizes of all that its content consists of: the bytes themselves, and what each stream in there has.
    parts: Vec<u64>,
}
impl Text {
    /// Puts all bytes at the beginning of `place`, without those that can be made again, and the contents of these right behind. `units`: of the streams in there, with the number of the stream
    /// and the notes, if there are any. Their contents lie in `place` already, which begins at `begin`. None if `text` does not come of it again.
    fn join<'a>(
        &self, text: &[u8], units: impl Iterator<Item = (usize, &'a Stream, &'a Unit, Option<&'a [u8]>)>, begin: u64,
        place: &mut [u8],
    ) -> Option<Joined> {
        let (mut inner, mut contents, mut parts) = (Vec::<Inner>::new(), Vec::new(), vec![0]);
        let (mut last, mut lost) = (usize::MAX, usize::MAX);
        for (i, s, u, notes) in units {
            // the units behind one that is lost need its content
            let Some(notes) = notes.filter(|_| lost != i) else {
                lost = i;
                continue;
            };
            let bytes = u.bytes();
            let size = (bytes.end - bytes.start) as usize;
            let (at, slices) = s.place(bytes);
            let (content, window, notes) = (u.size as usize, u.window.len(), heap::copy_of(notes));
            inner.add(Inner { at, size, slices, content, window, notes });
            contents.add(((s.content + u.at - begin) as usize, content));
            if core::mem::replace(&mut last, i) != i {
                parts.add(0);
            }
            *parts.last_mut().unwrap() += u.size;
        }
        let rest = (!inner.is_empty()).then(|| letters::take_out(&self.bytes, &inner));
        let bytes = rest.as_deref().unwrap_or(&self.bytes);
        // every content moves towards the beginning, if at all
        let mut end = bytes.len();
        for (from, n) in contents {
            place.copy_within(from..from + n, end);
            end += n;
        }
        place[..bytes.len()].copy_from_slice(bytes);
        parts[0] = bytes.len() as u64;
        let notes = letters::note(&self.run.setting, &inner);
        let good = letters::is_right(&notes, &place[..end], &self.bytes, text);
        debug_assert!(good, "letters do not come back");
        good.then_some(Joined { notes, parts })
    }
}
/// A stream of DEFLATE in a file, a picture of a GIF file or a run of letters.
struct Stream {
    /// Among the files, and where it begins in there.
    file: usize,
    at: usize,
    /// If it is cut into slices: where they are in the file, and all of them together.
    slices: Vec<Range<usize>>,
    together: Vec<u8>,
    units: Vec<Unit>,
    /// Where its content begins among all contents.
    content: u64,
    /// If it began in an earlier part of the file: the content before the first unit, which that needs.
    before: Vec<u8>,
    /// Of the packer, once it is known.
    manner: AtomicUsize,
    kind: Kind,
    /// It ends where nothing makes sense any more, and not where a stream may end.
    breaks_off: bool,
}
impl Stream {
    /// One that nobody has to recognise.
    fn alone(file: usize, at: usize, unit: Unit, kind: Kind) -> Self {
        Self {
            file,
            at,
            slices: Vec::new(),
            together: Vec::new(),
            units: vec![unit],
            content: 0,
            before: Vec::new(),
            manner: AtomicUsize::new(0),
            kind,
            breaks_off: false,
        }
    }
    /// Whether it has a packer that somebody has to find out about.
    const fn has_packer(&self) -> bool {
        matches!(self.kind, Kind::Packed)
    }
    fn packed(&self) -> u64 {
        self.units.last().map_or(0, |u| u.bytes().end)
    }
    fn size(&self) -> u64 {
        self.before.len() as u64 + self.units.iter().map(|u| u.size).sum::<u64>()
    }
    /// Its bytes, and perhaps others behind them.
    fn data<'a>(&'a self, file: &'a [u8]) -> &'a [u8] {
        if self.slices.is_empty() { &file[self.at..] } else { &self.together }
    }
    /// Where some of its bytes begin in the file, and the sizes of all slices but the last one.
    fn place(&self, bytes: Range<u64>) -> (usize, Vec<u32>) {
        let (mut from, mut left) = (bytes.start as usize, (bytes.end - bytes.start) as usize);
        let (mut begin, mut sizes) = (self.at + from, Vec::new());
        let mut found = false;
        for s in &self.slices {
            if from >= s.len() {
                from -= s.len();
                continue;
            }
            if !core::mem::replace(&mut found, true) {
                begin = s.start + from;
            }
            let here = (s.len() - from).min(left);
            (from, left) = (0, left - here);
            if left == 0 {
                break;
            }
            sizes.add(here as u32);
        }
        (begin, sizes)
    }
    /// If its content is a picture, complete and nothing else.
    fn picture(&self, file: &[u8]) -> Option<Lines> {
        let complete = self.before.is_empty() && self.units.last().is_some_and(|u| u.last);
        let lines = lines_of_png(file, self.at).filter(|_| complete)?;
        // in this order: a head can also say more than any number holds
        (lines.size as u64 <= Picture::MOST_LINE && lines.whole() as u64 == self.size()).then_some(lines)
    }
    /// Whether something in there is wrong for sure. It is followed to its end for that, however much of it gets opened, unless that is very far.
    fn has_mistakes(&self, file: &[u8]) -> bool {
        let has_checksum = level_said(file, self.at) != 4;
        self.breaks_off || self.before.is_empty() && replay::is_right(self.data(file), has_checksum, FAR) == Some(false)
    }
    /// Where the last of its bytes is in the file, and one more.
    fn end(&self) -> usize {
        let (begin, sizes) = self.place(0..self.packed());
        begin + self.packed() as usize + sizes.len() * BETWEEN as usize
    }
}
/// A stream that begins at `at`, behind the first two bytes of a chunk of a PNG file, goes on in the chunks that follow if they have
/// the same name. Empty if there is no other one.
fn slices_of_png(file: &[u8], at: usize) -> Vec<Range<usize>> {
    let mut slices = Vec::new();
    let Some(mut name) = at.checked_sub(6).filter(|n| file[*n..].starts_with(b"IDAT") && *n >= 4) else {
        return slices;
    };
    let mut begin = at;
    loop {
        let size = u32::from_be_bytes(file[name - 4..name].try_into().unwrap()) as usize;
        let end = (name + 4).saturating_add(size);
        if end <= begin || (end > file.len() && slices.is_empty()) {
            return Vec::new();
        }
        slices.add(begin..end.min(file.len()));
        let next = end.saturating_add(8);
        if file.get(next..next.saturating_add(4)) != Some(b"IDAT") {
            break;
        }
        // an empty one would have to be written down in another way
        (name, begin) = (next, next + 4);
        if file[name - 4..name] == [0; 4] || begin >= file.len() {
            break;
        }
    }
    if slices.len() == 1 { Vec::new() } else { slices }
}

/// A stream that is longer than the part of its file that has been read so far.
#[derive(Clone)]
pub struct Unfinished {
    /// Where it goes on: a byte of the file, and how many bits of that belong to what came before.
    pub at: u64,
    skip: u32,
    /// The content before.
    window: Vec<u8>,
}
impl Unfinished {
    /// `from`: from which byte of the file on the positions count.
    fn new(rest: Rest, from: u64) -> Self {
        Self { at: from + rest.begin / 8, skip: (rest.begin % 8) as u32, window: rest.window }
    }
}

/// What has been opened of some files, one batch after the other.
#[derive(Default)]
pub struct Opened {
    batches: Vec<Batch>,
}
#[derive(Default)]
pub struct Batch {
    contents: RawBytes,
    /// Where they lie, unless that is right behind the files already.
    own: Buffer<u8>,
    /// The content of every stream, as if it was a file. Offsets are those in `contents`.
    pub streams: Vec<FilePart>,
    /// In the order of the files. `from` counts from the beginning of `contents`, and the notes are still apart.
    units: Vec<(Remake, Vec<u8>)>,
    /// Content that nobody needs, because its bytes stay as they are.
    unused: Vec<Range<u64>>,
    /// What an archive that keeps versions has to remember of the contents. Places are those in `contents`.
    pub prints: Vec<NewPrint>,
}
impl Batch {
    /// Valid for as long as this is.
    pub fn contents(&self) -> RawBytes {
        self.contents
    }
    pub fn is_empty(&self) -> bool {
        self.units.is_empty()
    }
    /// Contents and notes.
    pub fn size(&self) -> u64 {
        self.contents.len() as u64 + self.units.iter().map(|u| u.1.len() as u64).sum::<u64>()
    }
    /// What is not coded because of it: bytes of files that are made again, and contents of no use.
    pub fn left_out(&self) -> u64 {
        self.units.iter().map(|u| u.0.size).chain(self.unused.iter().map(|r| r.end - r.start)).sum()
    }
    /// Moves everything that lies behind these gaps in the contents up. Returns how much less that makes them.
    fn close_gaps(&mut self, gaps: &[Range<u64>], contents: &mut [u8]) -> u64 {
        // how much is missing before each of them, and in the end
        let mut missing: Vec<u64> = heap::list(gaps.len() + 1);
        missing.push(0);
        for (i, g) in gaps.iter().enumerate() {
            let next = gaps.get(i + 1).map_or(contents.len(), |x| x.start as usize);
            let less = missing[i] + g.end - g.start;
            contents.copy_within(g.end as usize..next, (g.end - less) as usize);
            missing.push(less);
        }
        let up = |at: &mut u64| *at -= missing[gaps.partition_point(|g| g.end <= *at)];
        for (x, _) in &mut self.units {
            up(&mut x.from);
            x.picture.iter_mut().for_each(|p| up(&mut p.at));
        }
        self.streams.iter_mut().for_each(|f| up(&mut f.offset));
        for x in &mut self.unused {
            let size = x.end - x.start;
            up(&mut x.start);
            x.end = x.start + size;
        }
        missing[gaps.len()]
    }
    fn is_in_place(&self) -> bool {
        self.own.is_empty() && !self.contents.is_empty()
    }
    /// Only pieces of what stays as it is, and of contents that are used, may be found again.
    pub fn sort_out(&self, pieces: &mut [Vec<Piece>]) {
        let gone: Vec<(u64, u64)> =
            heap::gather(self.units.iter().flat_map(|u| u.0.places()).map(|(at, n)| (at, at + n)));
        pieces.iter_mut().for_each(|list| list.retain(|p| !touches(&gone, p.at(), p.end())));
    }
    /// The same for copies from older groups: what is made again is not copied as well.
    pub fn sort_out_copies(&self, copies: &mut Vec<Repeat>) {
        let mut gone = self.units.iter().flat_map(|u| u.0.places()).peekable();
        if gone.peek().is_none() {
            return;
        }
        let gone: Vec<(u64, u64)> = heap::gather(gone.map(|(at, n)| (at, at + n)));
        let mut rest = Vec::new();
        for c in core::mem::take(copies) {
            let mut at = c.to;
            let mut part = |a: u64, b: u64| {
                if a < b {
                    rest.add(Repeat { to: a, from: c.from + (a - c.to) as i64, size: b - a });
                }
            };
            for &(a, b) in gone[gone.partition_point(|x| x.1 <= at)..].iter().take_while(|x| x.0 < c.end()) {
                part(at, a);
                at = at.max(b);
            }
            part(at, c.end());
        }
        *copies = rest;
    }
    /// Cuts the contents like files, so that they are found in files with the same content. Pieces lie `from` bytes behind their
    /// place in the contents.
    pub fn cut(&self, knife: &Knife, from: u64, pool: &Pool, priority: Priority) -> Res<Vec<Vec<Piece>>> {
        let slices = self.streams.iter().flat_map(|f| {
            (0..f.size).step_by(Knife::STEP).map(|at| f.offset + at..f.offset + f.size.min(at + Knife::STEP as u64))
        });
        // small ones together
        let mut tasks: Vec<Vec<Range<u64>>> = Vec::new();
        let mut bytes = u64::MAX;
        for s in slices {
            if bytes >= UNIT {
                tasks.add(Vec::new());
                bytes = 0;
            }
            bytes += s.end - s.start;
            tasks.last_mut().unwrap().add(s);
        }
        let mut pieces: Vec<Vec<Piece>> = heap::gather(tasks.iter().map(|_| Vec::new()));
        let unused: Vec<(u64, u64)> = heap::gather(self.unused.iter().map(|r| (r.start + from, r.end + from)));
        pool.each_of(&mut pieces, priority, |t, pieces| {
            let _span = trace::span("fingerprints");
            for s in &tasks[t] {
                // they stay as long as this batch does
                let bytes = unsafe { self.contents.part(s.start as usize, (s.end - s.start) as usize) };
                knife.cut(bytes, from + s.start, pieces);
            }
            pieces.retain(|p| !touches(&unused, p.at(), p.end()));
            Ok(())
        })?;
        Ok(pieces)
    }
}
/// Whether a list that is sorted and does not overlap has something in [begin, end).
fn touches(all: &[(u64, u64)], begin: u64, end: u64) -> bool {
    let first = all.partition_point(|x| x.1 <= begin);
    all.get(first).is_some_and(|x| x.0 < end)
}

/// Where everything has come to lie behind the files of a group.
pub struct Placed {
    pub remakes: Vec<Remake>,
    /// Contents and notes, as files of the group.
    pub files: Vec<FilePart>,
    /// What is not coded: bytes that are made again, and unused contents. Sorted.
    pub holes: Vec<Repeat>,
}
impl Opened {
    pub fn is_empty(&self) -> bool {
        self.batches.is_empty()
    }
    pub fn size(&self) -> u64 {
        self.batches.iter().map(Batch::size).sum()
    }
    pub fn left_out(&self) -> u64 {
        self.batches.iter().map(Batch::left_out).sum()
    }
    /// Whether contents lie right behind the files already, so that only the notes are missing there.
    pub fn is_in_place(&self) -> bool {
        self.batches.first().is_some_and(Batch::is_in_place)
    }
    /// `batch`: from `Found::open()`.
    pub fn add(&mut self, batch: Batch) {
        debug_assert!(self.batches.is_empty() || !batch.is_in_place());
        if !batch.is_empty() {
            self.batches.add(batch);
        }
    }
    /// The batches, and how far behind the files the contents of each begin.
    pub fn batches(&self) -> impl Iterator<Item = (&Batch, u64)> {
        let mut at = 0;
        self.batches.iter().map(move |b| {
            at += b.contents.len() as u64;
            (b, at - b.contents.len() as u64)
        })
    }
    /// Puts all of it behind the files, which take `files` bytes. `to` has exactly the right size.
    pub fn place(self, files: u64, to: &mut [u8], pool: &Pool, priority: Priority) -> Res<Placed> {
        let mut placed = Placed { remakes: Vec::new(), files: Vec::new(), holes: Vec::new() };
        let mut notes = files + self.batches.iter().map(|b| b.contents.len() as u64).sum::<u64>();
        let first_notes = notes;
        // (from which batch, from where, to where, how much)
        const TASK: usize = 4 << 20;
        let mut tasks: Vec<(usize, usize, u64, usize)> = Vec::new();
        for (i, (b, at)) in self.batches().enumerate() {
            let begin = files + at;
            for from in (0..b.own.len()).step_by(TASK) {
                tasks.add((i, from, begin + from as u64, TASK.min(b.contents.len() - from)));
            }
            placed.files.add_each(b.streams.iter().map(|f| FilePart { offset: f.offset + begin, ..*f }));
            for (x, own) in &b.units {
                let size = own.len() as u64;
                let picture = x.picture.map(|p| Picture { at: p.at + begin, ..p });
                placed.remakes.add(Remake { from: x.from + begin, notes, notes_size: size, picture, ..x.clone() });
                notes += size;
            }
            placed.holes.add_each(b.unused.iter().map(|r| {
                let at = begin + r.start;
                Repeat { to: at, from: at as i64, size: r.end - r.start }
            }));
        }
        placed.holes.add_each(placed.remakes.iter().flat_map(Remake::holes));
        placed.holes.sort_unstable_by_key(|c| c.to);
        placed.files.add(FilePart { offset: first_notes, size: notes - first_notes, file_offset: 0 });
        let mut rest = &mut to[(first_notes - files) as usize..];
        for (_, own) in self.batches.iter().flat_map(|b| &b.units) {
            rest.split_off_mut(..own.len()).unwrap().copy_from_slice(own);
        }
        let to = Apart::new(to);
        pool.each(tasks.len(), priority, |t| {
            let (i, from, at, n) = tasks[t];
            // tasks do not overlap
            unsafe { to.part((at - files) as usize, n) }.copy_from_slice(&self.batches[i].own[from..from + n]);
            Ok(())
        })?;
        Ok(placed)
    }
}

/// What the standard level may spend. To find out what a packer did, and to do it again, takes much longer than anything else, and how long depends
/// on the content: a stream that has little of it for its packed bytes is worth more.
#[derive(Clone, Copy)]
pub struct Thrift {
    /// Of all streams together.
    pub content: u64,
    /// Of a stream, for every packed byte.
    pub ratio: u64,
    /// For finding out about packers. With the quick one, the lines of pictures stay as they are as well.
    pub effort: Effort,
}
impl Thrift {
    /// Room for that much content, for notes and for what headers do not tell.
    pub fn with_notes(&self) -> u64 {
        self.content + self.content / 32 + (1 << 20)
    }
}

/// Where a stream may begin in a file, if it begins there: behind which header.
fn stream_at(file: &[u8], at: usize) -> Option<usize> {
    let b = &file[at..];
    let number = |i: usize| b.get(i..i + 2).map(|x| usize::from(u16::from_le_bytes([x[0], x[1]])));
    match b[0] {
        b'P' if b.starts_with(b"PK\x03\x04") && number(8)? == 8 => Some(at + 30 + number(26)? + number(28)?),
        0x1f if b.starts_with(b"\x1f\x8b\x08") => {
            let flags = *b.get(3)?;
            let mut i = 10;
            if flags & 4 != 0 {
                i += 2 + number(10)?;
            }
            for name in [8, 16] {
                if flags & name != 0 {
                    i += b.get(i..)?.iter().take(4096).position(|c| *c == 0)? + 1;
                }
            }
            Some(at + i + if flags & 2 != 0 { 2 } else { 0 })
        }
        0x78 if matches!(b.get(1)?, 0x01 | 0x5e | 0x9c | 0xda) => Some(at + 2),
        // smaller windows only where they are to be expected: in PNG files and PDF documents
        x if x & 15 == 8 && x < 0x78 => {
            let y = *b.get(1)?;
            let fits = (u32::from(x) << 8 | u32::from(y)).is_multiple_of(31) && y & 0x20 == 0;
            let before = &file[..at];
            let known =
                || before.ends_with(b"IDAT") || before.ends_with(b"stream\r\n") || before.ends_with(b"stream\n");
            (fits && known()).then_some(at + 2)
        }
        _ => None,
    }
}
/// All places in a part of a file where a stream may begin: of its header, and of itself. All pictures of a GIF file come with its header, and with their sizes, also
/// those behind this part; what else seems to begin in between is inside of them.
fn find_streams(file: &[u8], part: Range<usize>, out: &mut Vec<(usize, usize, Option<(u64, u64)>)>) {
    let mut at = part.start;
    // as far as somebody has gone through the pictures of a GIF file, which come all at once
    let mut seen = 0;
    let mut check = |i: usize| {
        if i >= seen && file[i..].starts_with(b"GIF8") {
            seen = gif::places(file, i, |x| out.add((i, x.at, Some((x.packed, x.dots)))));
        } else if let Some(begin) = stream_at(file, i).filter(|x| *x < file.len()) {
            out.add((i, begin, None));
        }
    };
    if at == 0 && at < part.end {
        check(0);
        at = 1;
    }
    unsafe {
        let same = |x: __m256i, c: u8| _mm256_cmpeq_epi8(x, _mm256_set1_epi8(c as i8));
        let (and, or) = (|a, b| _mm256_and_si256(a, b), |a, b| _mm256_or_si256(a, b));
        while at + 32 <= part.end && at + 33 <= file.len() {
            let bytes = |i: usize| -> __m256i { load(file.as_ptr().add(i)) };
            let (before, x, next) = (bytes(at - 1), bytes(at), bytes(at + 1));
            let names = or(and(same(x, b'P'), same(next, b'K')), and(same(x, 0x1f), same(next, 0x8b)));
            let names = or(names, and(same(x, b'G'), same(next, b'I')));
            let levels = or(or(same(next, 0x01), same(next, 0x5e)), or(same(next, 0x9c), same(next, 0xda)));
            // x8 with a small x, but only behind "IDAT" and "stream"
            let small = same(and(x, _mm256_set1_epi8(0x8f_u8 as i8)), 8);
            let known = or(same(before, b'T'), same(before, b'\n'));
            let any = or(names, or(and(same(x, 0x78), levels), and(small, known)));
            let mut m = _mm256_movemask_epi8(any) as u32;
            while m != 0 {
                check(at + m.trailing_zeros() as usize);
                m &= m - 1;
            }
            at += 32;
        }
    }
    (at..part.end).for_each(check);
}

fn number(file: &[u8], at: usize, bytes: usize) -> u64 {
    let there = at.checked_add(bytes).and_then(|end| file.get(at..end));
    there.map_or(0, |b| b.iter().rev().fold(0, |n, b| n << 8 | u64::from(*b)))
}
/// What the directory at the end of a ZIP file says about its members: where each begins, how many packed bytes and how much content it
/// has. Sorted. Whoever uses that must not rely on it.
fn members_of_zip(file: &[u8]) -> Vec<(usize, u64, u64)> {
    let mut all = Vec::new();
    // behind it there may only be a comment
    let from = file.len().saturating_sub(22 + 0xffff);
    let Some(end) = file[from..].windows(4).rposition(|w| w == b"PK\x05\x06").map(|i| from + i) else { return all };
    let Some(mut at) = end.checked_sub(number(file, end + 12, 4) as usize) else { return all };
    // positions do not count what comes before the archive
    let Some(front) = at.checked_sub(number(file, end + 16, 4) as usize) else { return all };
    while at < end && file[at..].starts_with(b"PK\x01\x02") {
        all.add((front + number(file, at + 42, 4) as usize, number(file, at + 20, 4), number(file, at + 24, 4)));
        at += 46 + (28..=32).step_by(2).map(|i| number(file, at + i, 2) as usize).sum::<usize>();
    }
    all.sort_unstable();
    all
}
/// The lines of the picture whose first data begin at `at`, as its header has them.
fn lines_of_png(file: &[u8], at: usize) -> Option<Lines> {
    let first = at.checked_sub(6).filter(|n| file[*n..].starts_with(b"IDAT"))?;
    let from = first.saturating_sub(16 << 10); // colours, descriptions and the like come before
    let begin = file[from..first].windows(8).rposition(|w| w == b"\x89PNG\r\n\x1a\n")? + from;
    let field = |i: usize| file.get(begin + i).copied().map(u64::from);
    let long = |i: usize| (0..4).try_fold(0, |n, k| Some(n << 8 | field(i + k)?));
    let (width, height, depth) = (long(16)?, long(20)?, field(24)?);
    // a head can say anything: these are all that there are
    let colours = match (field(25)?, depth) {
        (0, 1 | 2 | 4 | 8 | 16) | (3, 1 | 2 | 4 | 8) => 1,
        (2, 8 | 16) => 3,
        (4, 8 | 16) => 2,
        (6, 8 | 16) => 4,
        _ => return None,
    };
    if field(28)? != 0 || width == 0 || height == 0 {
        return None; // several pictures, one finer than the other, or none at all
    }
    let size = (width * colours * depth).div_ceil(8) as usize;
    let step = (colours * depth).div_ceil(8) as usize;
    (step <= MOST_STEP && size < 1 << 40).then_some(Lines { count: height as usize, size, step })
}
/// Packed bytes and content of that picture.
fn sizes_of_png(file: &[u8], at: usize) -> Option<(u64, u64)> {
    let lines = lines_of_png(file, at)?;
    let first = at - 6;
    let slices = slices_of_png(file, at);
    let packed: usize = match &slices[..] {
        [] => {
            let size = u32::from_be_bytes(file.get(first - 4..first)?.try_into().ok()?) as usize;
            size.min(file.len() - first).saturating_sub(6)
        }
        all => all.iter().map(|s| s.len()).sum::<usize>().saturating_sub(4),
    };
    Some((packed as u64, (lines.count as u64).checked_mul(lines.size as u64 + 1)?))
}
/// The same for any stream that says how much it has. `header`: where it begins with that.
fn sizes_of(file: &[u8], header: usize, at: usize, zip: &OnceLock<Vec<(usize, u64, u64)>>) -> Option<(u64, u64)> {
    let there = (file.len() - at) as u64;
    let of = &file[header..];
    let (packed, content) = if of.starts_with(b"PK") {
        // small programs only know both when the member is complete
        if number(of, 6, 2) & 8 == 0 {
            (number(of, 18, 4), number(of, 22, 4))
        } else {
            let all = zip.get_or_init(|| members_of_zip(file));
            let i = all.binary_search_by_key(&header, |x| x.0).ok()?;
            (all[i].1, all[i].2)
        }
    } else if file[..header].ends_with(b"IDAT") {
        sizes_of_png(file, at)?
    } else {
        return None;
    };
    // nothing gets smaller than this, and nothing as good as this larger
    let makes_sense = packed != 0
        && packed <= there
        && content <= packed.saturating_mul(1100)
        && packed <= content + content / 8 + 64;
    makes_sense.then_some((packed, content))
}

/// How a packer calls its own level, 0 to 3, in the two bytes before a stream as zlib writes it. 4 if there is nothing like that.
fn level_said(file: &[u8], at: usize) -> usize {
    match at.checked_sub(2).and_then(|x| file.get(x..at)) {
        Some(&[a, b]) if a & 15 == 8 && (u32::from(a) << 8 | u32::from(b)).is_multiple_of(31) => usize::from(b >> 6),
        _ => 4,
    }
}
/// For every stream the one that is looked at first, as its packer most likely did both: in a file with several streams the largest
/// one that calls its level the same, as that tells the most, and else one of some files that follow each other. Pictures of GIF files and letters need nobody and are none.
fn guides_of<'a>(streams: &[Stream], file: impl Fn(usize) -> &'a [u8]) -> Vec<usize> {
    const HANDFUL: usize = 16;
    let size = |i: usize| if streams[i].has_packer() { streams[i].units[0].bytes().end } else { 0 };
    let mut guides: Vec<usize> = heap::list(streams.len());
    let mut alone: Option<(usize, usize)> = None; // the last of them that is a guide, and how many it has to guide
    let mut begin = 0;
    while begin < streams.len() {
        let count = streams[begin..].iter().take_while(|s| s.file == streams[begin].file).count();
        if count > 1 {
            let bytes = file(streams[begin].file);
            let mut largest = [usize::MAX; 5];
            let mut said: Vec<usize> = heap::list(count);
            for i in begin..begin + count {
                let level = level_said(bytes, streams[i].at);
                said.push(level);
                // the first one of those that are as large
                if streams[i].has_packer() && (largest[level] == usize::MAX || size(i) > size(largest[level])) {
                    largest[level] = i;
                }
            }
            let each = (begin..begin + count).zip(&said);
            guides.extend(each.map(|(i, level)| if streams[i].has_packer() { largest[*level] } else { i }));
            begin += count;
            continue;
        }
        let guide = if !streams[begin].has_packer() {
            begin
        } else {
            let (guide, left) = alone.filter(|x| x.1 != 0).unwrap_or((begin, HANDFUL));
            alone = Some((guide, left - 1));
            guide
        };
        guides.extend((begin..begin + count).map(|i| if streams[i].has_packer() { guide } else { i }));
        begin += count;
    }
    guides
}

/// The answers for the units of each stream.
fn by_stream<'a>(all: &'a [(usize, usize)], answers: &'a [bool]) -> impl Iterator<Item = &'a [bool]> {
    let mut rest = answers;
    all.chunk_by(|a, b| a.0 == b.0).map(move |x| rest.split_off(..x.len()).unwrap())
}
/// Undoes the line filters of pictures, which are the contents of some streams, where that makes them smaller. The others have no lines any more.
fn undo_lines(streams: &[Stream], mut pictures: &mut [(usize, Option<Lines>)], to: &Apart<u8>, hands: &Hands) -> Res {
    let size = |x: &(usize, Option<Lines>)| streams[x.0].size();
    let mut parties: Vec<&mut [(usize, Option<Lines>)]> = Vec::new();
    while let Some(first) = pictures.first() {
        let mut all = size(first);
        let more = pictures[1..].iter().take_while(|x| {
            all += size(x);
            all <= PARTY_OF_PICTURES as u64
        });
        let count = 1 + more.count();
        let party;
        (party, pictures) = pictures.split_at_mut(count);
        parties.add(party);
    }
    parties.sort_by_key(|p| core::cmp::Reverse(p.iter().map(size).sum::<u64>()));
    let spaces = Stock::<TrialSpace>::new();
    spaces.expect(parties.len());
    hands.pool.each_of(&mut parties, hands.priority, |_, party| {
        (hands.check)()?;
        let _span = trace::span("undo lines");
        // every stream has its own place
        let content = |i: usize| unsafe { to.part(streams[i].content as usize, streams[i].size() as usize) };
        let mut all: Vec<(usize, Lines, Buffer<u8>)> = heap::list(party.len());
        for (i, lines) in party.iter_mut() {
            let l = lines.take().unwrap_or_default();
            let mut undone = Buffer::with_size(l.whole());
            if lines::undo(content(*i), &l, &mut undone) {
                all.add((*i, l, undone));
            }
        }
        let pictures: Vec<Undone> =
            heap::gather(all.iter().map(|(i, l, undone)| Undone { content: content(*i), undone, lines: *l }));
        if pictures.is_empty() || !is_better_without_filters(&pictures, &mut spaces.take()) {
            return Ok(());
        }
        drop(pictures);
        for (i, l, undone) in all {
            content(i).copy_from_slice(&undone);
            let k = party.partition_point(|x| x.0 < i);
            party[k].1 = Some(l);
        }
        Ok(())
    })
}

/// Who does the work.
pub struct Hands<'a> {
    pub pool: &'a Pool,
    pub priority: Priority,
    /// Whether to go on.
    pub check: &'a (dyn Fn() -> Res + Sync),
}
/// Streams in some files of a group that are worth to be opened.
pub struct Found {
    /// First those in files, then those in texts, in the same order.
    streams: Vec<Stream>,
    /// How many of them lie in files.
    outer: usize,
    texts: Vec<Text>,
    /// Not everything is tried to recognise a packer.
    effort: Effort,
    /// Bytes in all of them.
    pub content: u64,
    /// For contents and notes together.
    room: u64,
    /// There is room for everything.
    pub enough: bool,
    /// The last file ends in the middle of a stream.
    pub unfinished: Option<Unfinished>,
}
impl Found {
    /// When nobody has looked.
    pub fn nothing() -> Self {
        let (streams, texts) = (Vec::new(), Vec::new());
        Self { streams, outer: 0, texts, effort: Effort::Thorough, content: 0, room: 0, enough: true, unfinished: None }
    }
}
/// Looks for what is packed in some files of a group. `room`: for contents and notes together. Streams are taken in the order in which
/// they come, as far as there is room. `before`: if the first file goes on in the middle of a stream, and the bytes of it from
/// there up to this part of the file. `known`: what an older version has as it is, sorted. With `thrift` only the best ones are taken, and how much there is of them in all does not count
/// for `Found::enough`.
pub fn find(
    raw: RawBytes, files: &[FilePart], before: Option<(Unfinished, Vec<u8>)>, room: u64, thrift: Option<Thrift>,
    known: &[Repeat], hands: &Hands,
) -> Res<Found> {
    let unit = if thrift.is_some() { SMALL_UNIT } else { UNIT };
    let Hands { pool, priority, check } = *hands;
    let _span = trace::span("(find)");
    // the files stay where they are until this returns
    let file = |i: usize| unsafe { raw.part(files[i].offset as usize, files[i].size as usize) };

    // Nearly all of it is there already, as it is. If it was opened it would have to be stored once more.
    let is_known = |i: usize, at: usize, end: usize| {
        let (begin, end) = (files[i].offset + at as u64, files[i].offset + end as u64);
        let near = &known[known.partition_point(|c| c.end() <= begin)..];
        let there = near.iter().take_while(|c| c.to < end).map(|c| c.end().min(end) - c.to.max(begin));
        there.sum::<u64>() > (end - begin) / 8 * 7
    };
    // places where something may be
    const SLICE: usize = 1 << 20;
    let mut slices: Vec<Vec<(usize, Range<usize>)>> = Vec::new();
    let mut bytes = usize::MAX;
    for (i, f) in files.iter().enumerate().filter(|(_, f)| f.size > LEAST) {
        for at in (0..f.size as usize).step_by(SLICE) {
            if bytes >= SLICE {
                slices.add(Vec::new());
                bytes = 0;
            }
            let part = at..(at + SLICE).min(f.size as usize);
            bytes += part.len();
            slices.last_mut().unwrap().add((i, part));
        }
    }
    let mut places: Vec<(Vec<Spot>, Vec<Vec<Run>>)> = heap::gather(slices.iter().map(|_| Default::default()));
    pool.each_of(&mut places, priority, |t, (places, runs)| {
        check()?;
        let _span = trace::span("find streams");
        let mut found = Vec::new();
        for (i, part) in &slices[t] {
            found.clear();
            find_streams(file(*i), part.clone(), &mut found);
            places.add_each(found.iter().map(|&(header, at, gif)| Spot { file: *i, header, at, gif }));
            runs.add(find_letters(file(*i), part.clone(), part.start.saturating_sub(BEFORE), ENOUGH));
        }
        Ok(())
    })?;
    let (places, runs): (Vec<_>, Vec<_>) = places.into_iter().unzip();
    let mut places: Vec<Spot> = heap::gather(places.into_iter().flatten());
    let slices = slices.iter().flatten().zip(runs.into_iter().flatten());
    let runs = whole_runs(slices.map(|((i, part), runs)| (*i, part.clone(), runs)), &file);
    let runs = heap::gather(runs.into_iter().filter(|(i, run)| !is_known(*i, run.at, run.at + run.size)));
    let most = thrift.map_or(room, |x| x.content.min(room));
    let (texts, within) = read_letters(runs, &file, files.len(), most, hands)?;
    places.add_all(&within);
    // and in what has been letters
    let file = |i: usize| i.checked_sub(files.len()).map_or_else(|| file(i), |k| &texts[k].bytes[..]);
    // these come first
    let known = texts.iter().map(|x| x.bytes.len() as u64).sum();
    let thrift = thrift.map(|x| Thrift { content: x.content.saturating_sub(known), ..x });
    if let Some(thrift) = thrift {
        places = the_best_of(places, &file, files.len() + texts.len(), thrift, hands)?;
    }

    // what is there indeed, and how much content it has
    let mut found: Vec<Option<Stream>> = heap::gather(places.iter().map(|_| None));
    // where the stream goes on that the last file may end with
    let rest = Mutex::new(None);
    let offer = |i: usize, at: usize, more: Unfinished| {
        let mut rest = lock(&rest);
        // the first one that goes on to the end has all others inside
        if i + 1 == files.len() && rest.as_ref().is_none_or(|x: &(usize, Unfinished)| at < x.0) {
            *rest = Some((at, more));
        }
    };
    let mut first = None;
    if let (Some((x, lead)), Some(f)) = (before, files.first()) {
        let _span = trace::span("follow streams");
        let (mut units, more) =
            replay::follow([&lead, file(0)], x.skip, &x.window, unit, lead.len() as u64 * 1100 + room);
        let breaks_off = more.is_none() && units.last().is_some_and(|u| !u.last);
        if let Some(more) = more {
            offer(0, 0, Unfinished::new(more, f.file_offset - lead.len() as u64));
        }
        // only what lies here as a whole
        units.retain(|u| u.bytes().start >= lead.len() as u64);
        if let Some(u) = units.first() {
            let (at, window) = (u.at, u.window.clone());
            for u in &mut units {
                (u.begin, u.end) = (u.begin - 8 * lead.len() as u64, u.end - 8 * lead.len() as u64);
                u.at = u.at - at + window.len() as u64;
            }
            first = Some(Stream {
                file: 0,
                at: 0,
                slices: Vec::new(),
                together: Vec::new(),
                units,
                content: 0,
                before: window,
                manner: AtomicUsize::new(0),
                kind: Kind::Packed,
                breaks_off,
            });
        }
    }
    // One by one: long ones often come one after the other, and whoever got several of them would make all others wait.
    pool.each_of(&mut found, priority, |k, found| {
        check()?;
        let _span = trace::span("follow streams");
        let Spot { file: i, at, gif, .. } = places[k];
        if let Some((packed, _)) = gif {
            if let Some(unit) = gif::follow(&file(i)[at..], packed, room.min(MOST_CONTENT))
                && packed >= LEAST
                && packed < unit.size / 100 * 97
            {
                *found = Some(Stream::alone(i, at, unit, Kind::Gif));
            }
            return Ok(());
        }
        let slices = slices_of_png(file(i), at);
        let mut together = Vec::new();
        slices.iter().for_each(|s| together.add_all(&file(i)[s.clone()]));
        let (units, manner) = (Vec::new(), AtomicUsize::new(0));
        let before = Vec::new();
        let kind = Kind::Packed;
        let breaks_off = false;
        let mut stream = Stream { file: i, at, slices, together, units, content: 0, before, manner, kind, breaks_off };
        let (units, more) = replay::follow([stream.data(file(i)), &[]], 0, &[], unit, room);
        stream.breaks_off = more.is_none() && units.last().is_some_and(|u| !u.last);
        // nobody can know after a few bytes
        if let Some(more) = more.filter(|x| stream.slices.is_empty() && (x.at != 0 || file(i).len() - at < 1 << 20))
            && let Some(f) = files.get(i)
        {
            offer(i, at, Unfinished::new(more, f.file_offset + at as u64));
        }
        stream.units = units;
        let packed = stream.packed();
        // what hardly got smaller will not do so now
        if packed >= LEAST && packed < stream.size() / 100 * 97 {
            *found = Some(stream);
        }
        Ok(())
    })?;
    let (mut streams, mut inner, mut end, mut content) = (Vec::<Stream>::new(), Vec::new(), (0, 0), 0u64);
    let mut enough = true;
    let mut within: Vec<Vec<Stream>> = heap::gather(texts.iter().map(|_| Vec::new()));
    let mut all: Vec<Stream> = heap::gather(first);
    for x in found.into_iter().flatten() {
        match x.file.checked_sub(files.len()) {
            Some(k) => within[k].add(x),
            None if is_known(x.file, x.at, x.end()) => {}
            None => all.add(x),
        }
    }
    all.add_each(texts.iter().enumerate().map(|(k, x)| {
        let unit = Unit { begin: 0, end: 8 * x.run.size as u64, at: 0, size: 0, last: true, window: Vec::new() };
        Stream::alone(x.file, x.run.at, unit, Kind::Letters(k))
    }));
    all.sort_by_key(|s| (s.file, s.at));
    for mut s in all {
        // not what only seems to be one, inside of another
        if (s.file, s.at) < end {
            continue;
        }
        end = (s.file, s.end());
        if let Kind::Letters(k) = s.kind {
            let most = room - room / 50;
            let mut whole = texts[k].bytes.len() as u64;
            if content + whole > most {
                enough = false;
                continue;
            }
            s.content = content;
            // Room for all, whether they can be made again or not.
            let mut end = 0;
            for mut x in core::mem::take(&mut within[k]) {
                if x.at < end || whole + x.size() > MOST_CONTENT {
                    continue;
                }
                if content + whole + x.size() > most {
                    enough = false;
                    break;
                }
                end = x.end();
                x.content = content + whole;
                whole += x.size();
                inner.add(x);
            }
            s.units[0].size = whole;
            content += whole;
            streams.add(s);
            continue;
        }
        // notes take a hundredth at most, usually
        let mut left = (room - room / 50).saturating_sub(content + s.before.len() as u64);
        let fits = s.units.iter().take_while(|u| {
            left = left.wrapping_sub(u.size);
            left <= room
        });
        let fits = fits.count();
        if fits < s.units.len() {
            enough = false;
            if s.slices.is_empty() && s.has_packer() {
                let more = core::mem::take(&mut s.units[fits]);
                offer(s.file, s.at, Unfinished::new(more, files[s.file].file_offset + s.at as u64));
            }
            s.units.truncate(fits);
        }
        if fits != 0 {
            s.content = content;
            content += s.size();
            streams.add(s);
        }
    }
    // that of a stream inside of another does not count
    let unfinished = rest
        .into_inner()
        .unwrap()
        .filter(|x| {
            end.0 + 1 != files.len() || x.0 == 0 || streams.last().is_none_or(|s| s.at >= x.0 || s.end() <= x.0)
        })
        .map(|x| x.1);
    let outer = streams.len();
    streams.add_each(inner);
    let effort = thrift.map_or(Effort::Thorough, |x| x.effort);
    Ok(Found { streams, outer, texts, effort, content, room, enough, unfinished })
}
/// So far before a slice of a file a run may begin that shows itself only there.
const BEFORE: usize = 4096;
/// Whoever looks at a slice alone goes on so far. That a run is longer, and where it began, shows when all slices have been looked at.
const ENOUGH: usize = 1 << 20;
/// Bytes that stand as letters in a part of a file.
fn find_letters(file: &[u8], part: Range<usize>, from: usize, most: usize) -> Vec<Run> {
    let (mut stretches, mut runs) = (Vec::new(), Vec::new());
    letters::stretches(file, part, |x| stretches.add(x));
    if !stretches.is_empty() {
        let _span = trace::span("find letters");
        letters::runs(file, stretches, from, most, |run| runs.add(run));
    }
    runs
}
/// What has been found in slices of files, which come in order, as if somebody had gone through each file from its beginning to its end.
fn whole_runs<'a>(
    slices: impl Iterator<Item = (usize, Range<usize>, Vec<Run>)>, file: &impl Fn(usize) -> &'a [u8],
) -> Vec<(usize, Run)> {
    let mut all = Vec::new();
    let (mut last, mut seen) = (usize::MAX, 0);
    for (i, part, mut runs) in slices {
        if core::mem::replace(&mut last, i) != i {
            seen = 0;
        }
        if seen >= part.end {
            continue;
        }
        let is_cut = runs.iter().any(|r| r.bytes + 3 >= ENOUGH);
        if seen > part.start || is_cut || runs.first().is_some_and(|r| r.at < seen) {
            runs = find_letters(file(i), part, seen, letters::MOST);
        }
        for run in runs {
            seen = run.at + run.size;
            all.add((i, run));
        }
    }
    all
}
/// The bytes that letters in files stand for, up to `most` of them, and places in them where a stream may begin. Texts count as files behind the others, of which there are `files`.
fn read_letters<'a>(
    runs: Vec<(usize, Run)>, file: &(impl Fn(usize) -> &'a [u8] + Sync), files: usize, most: u64, hands: &Hands,
) -> Res<(Vec<Text>, Vec<Spot>)> {
    let Hands { pool, priority, check } = *hands;
    let mut left = most;
    let runs = runs.into_iter().filter(|(_, run)| {
        let fits = run.bytes as u64 <= left;
        left -= if fits { run.bytes as u64 } else { 0 };
        fits
    });
    let mut texts: Vec<(Text, Vec<Spot>)> =
        heap::gather(runs.map(|(file, run)| (Text { file, run, bytes: Vec::new() }, Vec::new())));
    pool.each_of(&mut texts, priority, |k, (x, places)| {
        check()?;
        let _span = trace::span("read letters");
        x.bytes = letters::read(file(x.file), &x.run);
        let mut found = Vec::new();
        find_streams(&x.bytes, 0..x.bytes.len(), &mut found);
        places.add_each(found.iter().map(|&(header, at, gif)| Spot { file: files + k, header, at, gif }));
        Ok(())
    })?;
    let (texts, places): (Vec<Text>, Vec<Vec<Spot>>) = texts.into_iter().unzip();
    Ok((texts, heap::joined(&places)))
}
/// A place in a file where a stream may begin, and its header.
#[derive(Clone, Copy)]
struct Spot {
    file: usize,
    header: usize,
    at: usize,
    /// If it is a picture of a GIF file: packed bytes, and how many dots there should be.
    gif: Option<(u64, u64)>,
}
/// Packed bytes and content of a stream that says nothing about them, judging by its beginning.
fn sizes_by_looking(file: &[u8], header: usize, at: usize, thrift: Thrift) -> Option<(u64, u64)> {
    let (packed, content, is_all) = replay::peek(&file[at..], 128 << 10)?;
    if is_all || packed == 0 || content > packed.saturating_mul(thrift.ratio) {
        return Some((packed, content));
    }
    if header != 0 || !file.starts_with(b"\x1f\x8b") {
        return replay::peek(&file[at..], thrift.content.min(16 << 20)).map(|x| (x.0, x.1));
    }
    // A GZIP file has its size at the end, but the group may only have a part of it.
    let there = (file.len() - at) as u64;
    let (likely, told) = (content * there / packed, number(file, file.len() - 4, 4));
    Some((there, if (likely / 4..=likely.saturating_mul(4)).contains(&told) { told } else { likely }))
}
/// Those of the places where there is the least content for a packed byte, until there is as much as may be. Most streams say how large they
/// are, so that nobody has to unpack them for that.
fn the_best_of<'a>(
    places: Vec<Spot>, file: &(impl Fn(usize) -> &'a [u8] + Sync), files: usize, thrift: Thrift, hands: &Hands,
) -> Res<Vec<Spot>> {
    let Hands { pool, priority, check } = *hands;
    let mut directories = Vec::new();
    directories.make_room(files);
    directories.resize_with(files, OnceLock::new);
    let mut sizes: Vec<Option<(u64, u64)>> = heap::filled(None, places.len());
    const HANDFUL: usize = 64;
    let mut handfuls: Vec<&mut [Option<(u64, u64)>]> = heap::gather(sizes.chunks_mut(HANDFUL));
    pool.each_of(&mut handfuls, priority, |k, sizes| {
        let _span = trace::span("sizes of streams");
        for (x, size) in places[k * HANDFUL..].iter().zip(sizes.iter_mut()) {
            *size = x.gif.or_else(|| sizes_of(file(x.file), x.header, x.at, &directories[x.file]));
        }
        Ok(())
    })?;
    // The others have to be looked at, but not what only seems to be a stream, inside of another.
    let mut others: Vec<(usize, Option<(u64, u64)>)> = Vec::new();
    let mut end = (0, 0);
    for (i, (x, size)) in places.iter().zip(&sizes).enumerate() {
        match size {
            Some((packed, _)) => end = end.max((x.file, x.at + *packed as usize)),
            None if (x.file, x.at) >= end => others.add((i, None)),
            None => {}
        }
    }
    pool.each_of(&mut others, priority, |_, (i, size)| {
        check()?;
        let _span = trace::span("sizes of streams");
        let x = places[*i];
        *size = sizes_by_looking(file(x.file), x.header, x.at, thrift);
        Ok(())
    })?;
    for (i, size) in others {
        sizes[i] = size;
    }
    let mut order: Vec<(u64, usize)> = Vec::new();
    for (i, size) in sizes.iter().enumerate() {
        if let Some((packed, content)) = *size
            && packed >= LEAST
            && content <= packed.saturating_mul(thrift.ratio)
        {
            order.add((content * 64 / packed, i));
        }
    }
    order.sort_unstable();
    let mut left = thrift.content;
    order.retain(|&(_, i)| {
        let content = sizes[i].unwrap().1;
        let fits = content <= left;
        left -= if fits { content } else { 0 };
        fits
    });
    order.sort_unstable_by_key(|x| x.1);
    Ok(heap::gather(order.into_iter().map(|(_, i)| places[i])))
}
impl Found {
    pub fn is_empty(&self) -> bool {
        self.streams.is_empty()
    }
    /// Bytes of files that are made again if all goes well.
    pub fn packed(&self) -> u64 {
        let units = self.streams[..self.outer].iter().flat_map(|s| &s.units);
        units.map(|u| u.bytes().end - u.bytes().start).sum()
    }
    /// What a file or a text has.
    fn file<'a>(texts: &'a [Text], raw: RawBytes, files: &[FilePart], i: usize) -> &'a [u8] {
        // files stay where they are as long as somebody looks at them
        let there = || unsafe { raw.part(files[i].offset as usize, files[i].size as usize) };
        i.checked_sub(files.len()).map_or_else(there, |k| &texts[k].bytes)
    }
    /// Nothing but the contents, to see what of them is known already. That takes far less time than notes. Pictures keep the filters of their lines here,
    /// so the archive may know a little more than it seems.
    pub fn contents(&self, raw: RawBytes, files: &[FilePart], hands: &Hands) -> Res<Batch> {
        let _span = trace::span("(see contents)");
        let mut contents = Buffer::<u8>::with_size(self.content as usize);
        let to = Apart::new(&mut contents);
        let all: Vec<(&Stream, &Unit)> =
            heap::gather(self.streams.iter().flat_map(|s| s.units.iter().map(move |u| (s, u))));
        hands.pool.each(all.len(), hands.priority, |n| {
            (hands.check)()?;
            let _span = trace::span("unpack streams");
            let (s, u) = all[n];
            let file = Self::file(&self.texts, raw, files, s.file);
            // every unit has its own place
            if u.at == s.before.len() as u64 && !s.before.is_empty() {
                unsafe { to.part(s.content as usize, s.before.len()) }.copy_from_slice(&s.before);
            }
            if let Kind::Letters(k) = s.kind {
                // what is packed in there has places of its own behind that
                let bytes = &self.texts[k].bytes;
                unsafe { to.part(s.content as usize, bytes.len()) }.copy_from_slice(bytes);
                return Ok(());
            }
            let content = unsafe { to.part((s.content + u.at) as usize, u.size as usize) };
            let good = match s.kind {
                Kind::Gif => gif::unpack(s.data(file), u, content),
                _ => replay::unpack(s.data(file), u, content),
            };
            if !good {
                content.fill(0);
            }
            Ok(())
        })?;
        let mut streams: Vec<FilePart> = heap::gather(self.streams.iter().map(|s| {
            let size = if let Kind::Letters(k) = s.kind { self.texts[k].bytes.len() as u64 } else { s.size() };
            FilePart { offset: s.content, size, file_offset: 0 }
        }));
        streams.sort_by_key(|f| f.offset);
        Ok(Batch {
            contents: RawBytes::new(contents.ptr(), contents.len()),
            own: contents,
            streams,
            ..Default::default()
        })
    }
    /// Opens all of them. `behind`: memory behind the files that nobody uses, with room for contents and notes. Without it the contents get
    /// their own.
    pub fn open(self, raw: RawBytes, files: &[FilePart], behind: Option<&mut [u8]>, hands: &Hands) -> Res<Batch> {
        if self.is_empty() {
            return Ok(Batch::default());
        }
        let _span = trace::span("(open)");
        let Hands { pool, priority, check } = *hands;
        let Self { streams, outer, texts, content, room, effort, .. } = self;
        let file = |i: usize| Self::file(&texts, raw, files, i);

        let mut own = Buffer::<u8>::new();
        let contents = match behind {
            Some(behind) => &mut behind[..content as usize],
            None => {
                own.resize(content as usize);
                &mut own[..]
            }
        };
        let to = Apart::new(contents);
        let guides = guides_of(&streams, file);
        let all: Vec<(usize, usize)> =
            heap::gather(streams.iter().enumerate().flat_map(|(i, s)| (0..s.units.len()).map(move |k| (i, k))));
        let mut notes: Vec<Option<Vec<u8>>> = heap::gather(all.iter().map(|_| None));
        let results = Apart::new(&mut notes);
        let manner_of = |i: usize| &streams[i].manner;
        let take_notes = |n: usize, is_known: bool| {
            let (i, k) = all[n];
            let (s, u) = (&streams[i], &streams[i].units[k]);
            let data = s.data(file(s.file));
            let mut manner = manner_of(i).load(Ordering::Relaxed);
            if matches!(s.kind, Kind::Letters(_)) {
                return; // that depends on what is packed in there
            }
            // every unit has its own place, for its content and for its notes
            if k == 0 && !s.before.is_empty() {
                unsafe { to.part(s.content as usize, s.before.len()) }.copy_from_slice(&s.before);
            }
            let content = unsafe { to.part((s.content + u.at) as usize, u.size as usize) };
            if manner == STRANGE || u.size > MOST_CONTENT {
                // The content is of no use then. But everybody who looks at the group sees its place, and nobody knows what stands there now.
                return content.fill(0);
            }
            *unsafe { results.at(n) } = match s.kind {
                Kind::Gif => gif::note(data, u, content),
                _ => replay::note(data, u, content, &mut manner, is_known, effort),
            };
        };
        // The packers of those that tell something about others, and of streams with several units: if the beginning is as nobody can foretell, so
        // is the rest. Everybody whose packer is known goes on at once: some are found out in no time, and others take longer than all the rest together.
        let leads = |i: usize| guides[i] == i || streams[i].units.len() > 1;
        let size = |n: usize| streams[all[n].0].units[all[n].1].size;
        let mut led: Vec<Vec<usize>> = heap::filled(Vec::new(), streams.len());
        for (n, &(i, _)) in all.iter().enumerate() {
            led[if leads(i) { i } else { guides[i] }].add(n);
        }
        let mut leaders: Vec<usize> = heap::gather((0..streams.len()).filter(|i| leads(*i)));
        leaders.sort_by_key(|i| core::cmp::Reverse(streams[*i].units[0].size));
        for i in &leaders {
            led[*i].sort_by_key(|n| core::cmp::Reverse(size(*n)));
        }
        pool.each(leaders.len(), priority, |t| {
            check()?;
            let (leader, tasks) = (leaders[t], &led[leaders[t]]);
            if streams[leader].has_packer() {
                let _span = trace::span("recognise");
                let s = &streams[leader];
                let manner = replay::recognise(s.data(file(s.file)), &s.units[0], 0, effort).unwrap_or(STRANGE);
                s.manner.store(manner, Ordering::Relaxed);
                let guess = if manner == STRANGE { 0 } else { manner };
                for i in tasks.iter().map(|n| all[*n].0).filter(|i| *i != leader) {
                    manner_of(i).store(guess, Ordering::Relaxed);
                }
            }
            pool.each(tasks.len(), priority, |t| {
                check()?;
                let _span = trace::span("take notes");
                take_notes(tasks[t], all[tasks[t]].0 == leader);
                Ok(())
            })
        })?;

        // Some files cut a stream into parts and put something between them: PostgreSQL five bytes after every 4 KB, compound files (Inventor, old Office documents) a table of 512 bytes after every 64 KB.
        // Read as if that belonged to the stream, DEFLATE finds its way back after each of these places, but the content has mistakes in it, and the notes are long. With five bytes after every 4 KB
        // that takes more than the packed bytes did, with a table now and then it still takes far less. So a sample decides.
        let mut suspects: Vec<(Range<usize>, bool)> = Vec::new();
        let mut n = 0;
        while n < all.len() {
            let i = all[n].0;
            let own = n..n + streams[i].units.len();
            n = own.end;
            let long: usize = notes[own.clone()].iter().flatten().map(Vec::len).sum();
            if streams[i].has_packer() && long as u64 * LONG_NOTES > streams[i].packed() {
                suspects.add((own, true));
            }
        }
        pool.each_of(&mut suspects, priority, |_, (own, pays)| {
            check()?;
            let _span = trace::span("look for mistakes");
            let s = &streams[all[own.start].0];
            // the content of units without notes is not there
            let noted = own.clone().filter_map(|n| Some((notes[n].as_ref()?.len() as u64, &s.units[all[n].1])));
            let Some((long, u)) = noted.max_by_key(|x| x.1.size) else { return Ok(()) };
            let packed = u.bytes().end - u.bytes().start;
            // nobody changes contents now
            let content = &*unsafe { to.part((s.content + u.at) as usize, u.size as usize) };
            let sample = content.len().min(1 << 20);
            let some = &content[(content.len() - sample) / 2..][..sample];
            let mut space = TrialSpace::default();
            let is_shorter = |left: u64| left * u.size / sample.max(1) as u64 + long * 3 / 4 < packed;
            // The sample knows nothing of numbers, so right content is always worth a try.
            *pays = is_shorter(try_matches(some, false, &mut space))
                || is_shorter(try_sorting(some, &mut space))
                || !s.has_mistakes(file(s.file));
            Ok(())
        })?;
        for (own, _) in suspects.into_iter().filter(|x| !x.1) {
            notes[own].fill(None);
        }

        // Now it is known which of the streams in texts can be made again.
        let first = all.partition_point(|x| x.0 < outer);
        let within: Vec<Option<Vec<u8>>> = heap::gather(notes.drain(first..));
        let (all, units_within) = all.split_at(first);
        // The same letters can stand in something that has been packed, a page and an archive with that page for example. Nobody opens them there, so they stay as they are here, too, and
        // one is a copy of the other.
        let mut same: Vec<(usize, Vec<u64>)> = Vec::new();
        if !texts.is_empty() {
            let is_there: Vec<bool> = heap::gather(notes.iter().map(Option::is_some));
            let whole = all.chunk_by(|a, b| a.0 == b.0).zip(by_stream(all, &is_there));
            same.add_each(whole.filter(|(_, there)| there.iter().all(|x| *x)).map(|(x, _)| (x[0].0, Vec::new())));
        }
        pool.each_of(&mut same, priority, |_, (i, texts)| {
            check()?;
            let _span = trace::span("find letters");
            let s = &streams[*i];
            // nobody changes contents now
            let content = &*unsafe { to.part(s.content as usize, s.size() as usize) };
            let runs = find_letters(content, 0..content.len(), 0, letters::MOST);
            texts.add_each(runs.iter().map(|run| hash_bytes(&content[run.at..run.at + run.size])));
            Ok(())
        })?;
        let mut same: Vec<u64> = heap::gather(same.into_iter().flat_map(|x| x.1));
        same.sort_unstable();
        let letters = (0..outer).filter(|i| matches!(streams[*i].kind, Kind::Letters(_)));
        let mut joined: Vec<(usize, Option<Joined>)> = heap::gather(letters.map(|i| (i, None)));
        pool.each_of(&mut joined, priority, |_, (i, joined)| {
            check()?;
            let _span = trace::span("join letters");
            let s = &streams[*i];
            let Kind::Letters(k) = s.kind else { return Ok(()) };
            let begin = units_within.partition_point(|x| streams[x.0].file < files.len() + k);
            let units = units_within[begin..].iter().zip(&within[begin..]);
            let units =
                units.take_while(|(x, _)| streams[x.0].file == files.len() + k).map(|(&(i, k), notes)| (i, k, notes));
            // all others are done, and every text has a place of its own
            let place = unsafe { to.part(s.content as usize, s.size() as usize) };
            let run = &texts[k].run;
            let text = &file(s.file)[run.at..run.at + run.size];
            if same.binary_search(&hash_bytes(text)).is_ok() {
                return Ok(());
            }
            *joined = texts[k].join(
                text,
                units.map(|(i, k, notes)| (i, &streams[i], &streams[i].units[k], notes.as_deref())),
                s.content,
                place,
            );
            Ok(())
        })?;
        for (i, x) in &mut joined {
            notes[all.partition_point(|u| u.0 < *i)] = x.as_mut().map(|x| core::mem::take(&mut x.notes));
        }
        let joined = |i: usize| joined[joined.binary_search_by_key(&i, |x| x.0).ok()?].1.as_ref();

        // a group must never have more than the format allows
        let mut left = room - content;
        for x in &mut notes {
            match x {
                Some(x) if x.len() as u64 <= left => left -= x.len() as u64,
                _ => *x = None,
            }
        }
        let mut batch = Batch::default();
        let is_opened: Vec<bool> = heap::gather(notes.iter().map(Option::is_some));
        // Nobody needs the lines of pictures as they were any more: all notes are there.
        let mut pictures: Vec<(usize, Option<Lines>)> = Vec::new();
        for (mine, opened) in all.chunk_by(|a, b| a.0 == b.0).zip(by_stream(all, &is_opened)) {
            let i = mine[0].0;
            if effort != Effort::Quick && opened.iter().all(|x| *x) {
                pictures.add((i, streams[i].picture(file(streams[i].file))));
            }
        }
        pictures.retain(|x| x.1.is_some());
        undo_lines(&streams, &mut pictures, &to, hands)?;
        let undone = |i: usize| -> Option<Picture> {
            let k = pictures.binary_search_by_key(&i, |x| x.0).ok()?;
            Some(Picture { at: streams[i].content, lines: pictures[k].1? })
        };
        // Letters mostly take less than there was room for.
        let mut gaps: Vec<Range<u64>> = Vec::new();
        for (n, (&(i, k), notes)) in all.iter().zip(notes).enumerate() {
            let (s, u) = (&streams[i], &streams[i].units[k]);
            let from = s.content + u.at;
            let Some(notes) = notes else {
                if matches!(s.kind, Kind::Letters(_)) {
                    gaps.add(from..from + u.size); // they stay letters
                    continue;
                }
                // The next one may need the end of it. Nobody has written that yet if there was too much content or it was too strange, and memory
                // that nobody has written has things in it from elsewhere.
                let next = all.get(n + 1).filter(|x| x.0 == i && is_opened[n + 1]);
                let window = next.map_or(&[][..], |x| &s.units[x.1].window);
                let end = from + u.size - window.len() as u64;
                unsafe { to.part(end as usize, window.len()) }.copy_from_slice(window);
                // what came before the first one is for that one alone
                let begin = if k == 0 { s.content } else { from };
                if begin < end {
                    batch.unused.add(begin..end);
                }
                continue;
            };
            let content = joined(i).map_or(u.size, |x| x.parts.iter().sum());
            if content < u.size {
                gaps.add(from + content..from + u.size);
            }
            let bytes = u.bytes();
            let size = bytes.end - bytes.start;
            let (begin, slices) = s.place(bytes);
            let x = Remake {
                to: files[s.file].offset + begin as u64,
                size,
                slices,
                from,
                content,
                window: u.window.len() as u64,
                picture: undone(i),
                ..Default::default()
            };
            batch.units.add((x, notes));
        }
        for (i, s) in streams[..outer].iter().enumerate() {
            let mut at = s.content;
            let mut add = |size: u64| {
                if size != 0 {
                    batch.streams.add(FilePart { offset: at, size, file_offset: 0 });
                }
                at += size;
            };
            if matches!(s.kind, Kind::Letters(_)) {
                // otherwise nothing is left of its place
                if let Some(x) = joined(i).filter(|_| is_opened[all.partition_point(|u| u.0 < i)]) {
                    x.parts.iter().for_each(|n| add(*n));
                }
            } else {
                // filters and dots have nothing in common
                let filters = undone(i).map_or(0, |p| p.lines.count as u64);
                add(filters);
                add(s.size() - filters);
            }
        }
        let size = content - batch.close_gaps(&gaps, contents);
        batch.contents = RawBytes::new(contents.as_ptr(), size as usize);
        if !own.is_empty() {
            own.resize(size as usize);
        }
        batch.own = own;
        Ok(if batch.is_empty() { Batch::default() } else { batch })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A program has thousands of icons that somebody has packed at one level, and a few pictures at another one. Each kind has its own guide, or everybody would have to be recognised alone.
    #[test]
    fn a_guide_for_every_level() {
        let sizes = [(0xda, 900), (0x9c, 300), (0x9c, 500), (0xda, 200), (0x9c, 500), (0, 700), (0x01, 100)];
        let (mut file, mut streams) = (Vec::new(), Vec::new());
        for (level, size) in sizes {
            file.extend([if level == 0 { b'?' } else { 0x78 }, level]);
            let unit = Unit { end: 8 * size, size, last: true, ..Default::default() };
            streams.push(Stream::alone(0, file.len(), unit, Kind::Packed));
            file.resize(file.len() + size as usize, b'x');
        }
        // letters are nobody's guide and have none
        streams.push(Stream::alone(0, 50, Unit { end: 80_000, size: 10_000, ..Default::default() }, Kind::Letters(0)));
        assert_eq!(guides_of(&streams, |_| &file[..]), [0, 2, 2, 0, 2, 5, 6, 7]);
    }

    /// Whoever looks at slices of a file has to find what somebody finds who goes through all of it, wherever runs of letters begin and end and however long they are.
    #[test]
    fn letters_in_slices() {
        let letters = letters::Alphabet::Base64.letters();
        let mut x = 1u64;
        let mut letter = || {
            x = x.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
            letters[(x >> 58) as usize]
        };
        let mut file = Vec::new();
        for (lines, width) in
            [(40, 76), (3, 5000), (20_000, 64), (1, 3 << 20), (1, 12 << 20), (100, 60), (9, 1000), (400, 72), (1, 700)]
        {
            for _ in 0..lines {
                file.extend((0..width).map(|_| letter()));
                file.extend(b"\r\n");
            }
            file.extend(b"-- 1, 2, 3 and so on --\r\n");
        }
        let whole = find_letters(&file, 0..file.len(), 0, letters::MOST);
        // the longest one is cut
        assert_eq!(whole.len(), 10);
        assert!(whole.iter().map(|r| r.size).sum::<usize>() > file.len() - 1000);
        for slice in [1 << 20, 1 << 19, 300_000, 5 * 4096, 32 * 101] {
            let slices = (0..file.len()).step_by(slice).map(|at| {
                let part = at..file.len().min(at + slice);
                let runs = find_letters(&file, part.clone(), at.saturating_sub(BEFORE), ENOUGH);
                (0, part, runs)
            });
            let all = whole_runs(slices, &|_| &file[..]);
            assert!(all.iter().map(|x| &x.1).eq(&whole), "slices of {slice} bytes: {} runs", all.len());
        }
    }

    /// Letters may have as many bytes as there is room for, and not one more. One that is too large does not keep others away.
    #[test]
    fn room_for_letters() {
        let letters = letters::Alphabet::Base64.letters();
        let mut file = Vec::new();
        for bytes in [900, 3000, 600] {
            file.extend((0..bytes / 3 * 4).map(|i: usize| letters[i * i * 7 / 5 % 64]));
            file.extend(b"\r\n-- 1 --\r\n");
        }
        let runs: Vec<(usize, Run)> =
            find_letters(&file, 0..file.len(), 0, letters::MOST).into_iter().map(|r| (0, r)).collect();
        let pool = Pool::new(2).unwrap();
        let hands = Hands { pool: &pool, priority: Priority::Normal, check: &|| Ok(()) };
        for (most, there) in [
            (4500, &[900, 3000, 600][..]),
            (4499, &[900, 3000]),
            (3900, &[900, 3000]),
            (1500, &[900, 600]),
            (899, &[600]),
            (0, &[]),
        ] {
            let texts = read_letters(runs.clone(), &|_| &file[..], 1, most, &hands).ok().unwrap().0;
            assert_eq!(texts.iter().map(|x| x.bytes.len()).collect::<Vec<_>>(), there, "{most} bytes");
        }
    }

    /// Everything behind a gap moves up, and whoever knows a place in there has to hear of it.
    #[test]
    fn gaps_are_closed() {
        let mut contents = *b"first..second....third.rest";
        let picture = |at: u64| Some(Picture { at, lines: Lines::default() });
        let unit = |from: u64, content: u64, picture| Remake { from, content, picture, ..Default::default() };
        let part = |offset: u64, size: u64| FilePart { offset, size, file_offset: 0 };
        let mut batch = Batch {
            units: vec![
                (unit(0, 5, None), Vec::new()),
                (unit(7, 6, picture(7)), Vec::new()),
                (unit(17, 5, None), Vec::new()),
            ],
            streams: vec![part(0, 5), part(7, 6), part(17, 5), part(23, 4)],
            unused: vec![7..13, 23..27],
            ..Default::default()
        };
        assert_eq!(batch.close_gaps(&[5..7, 13..17, 22..23], &mut contents), 7);
        assert_eq!(&contents[..20], b"firstsecondthirdrest");
        assert_eq!(batch.units.iter().map(|x| x.0.from).collect::<Vec<_>>(), [0, 5, 11]);
        assert_eq!(batch.units[1].0.picture, picture(5));
        assert_eq!(batch.streams, [part(0, 5), part(5, 6), part(11, 5), part(16, 4)]);
        assert_eq!(batch.unused, [5..11, 16..20]);
        let mut same = *b"nothing";
        assert_eq!(Batch::default().close_gaps(&[], &mut same), 0);
        assert_eq!(&same, b"nothing");
    }

    #[test]
    fn slices() {
        let chunk = |name: &[u8], data: &[u8]| [&(data.len() as u32).to_be_bytes()[..], name, data, b"crc!"].concat();
        let some = |sizes: &[usize]| {
            let mut file = b"\x89PNG".to_vec();
            file.extend(chunk(b"IHDR", &[0; 13]));
            let at = file.len() + 10;
            sizes.iter().for_each(|n| file.extend(chunk(b"IDAT", &vec![b'.'; *n])));
            file.extend(chunk(b"IEND", b""));
            (file, at)
        };
        let (file, at) = some(&[100, 50, 7]);
        let slices = slices_of_png(&file, at);
        assert_eq!(slices, [at..at + 98, at + 110..at + 160, at + 172..at + 179]);
        // cut off in the middle, and what is no slice at all
        assert_eq!(slices_of_png(&file[..at + 120], at), [at..at + 98, at + 110..at + 120]);
        assert!(slices_of_png(&file[..at + 40], at).is_empty() && slices_of_png(&file, at + 1).is_empty());
        for sizes in [&[100][..], &[1, 50], &[2, 50], &[0, 9]] {
            let (file, at) = some(sizes);
            assert!(slices_of_png(&file, at).is_empty(), "{sizes:?}");
        }
        let s = Stream {
            file: 0,
            at,
            slices,
            together: Vec::new(),
            units: Vec::new(),
            content: 0,
            before: Vec::new(),
            manner: Default::default(),
            kind: Kind::Packed,
            breaks_off: false,
        };
        for (bytes, begin, sizes) in [
            (0..98, 0, &[][..]),
            (0..99, 0, &[98]),
            (98..100, 110, &[]),
            (90..155, 90, &[8, 50]),
            (148..150, 172, &[]),
            (147..149, 159, &[1]),
        ] {
            assert_eq!(s.place(bytes.clone()), (at + begin, sizes.to_vec()), "{bytes:?}");
        }
        let x = Remake { to: 1000, size: 65, slices: vec![8, 50], ..Default::default() };
        assert_eq!(x.places().collect::<Vec<_>>(), [(1000, 8), (1020, 50), (1082, 7)]);
        assert_eq!(x.end(), 1089);
    }

    #[test]
    fn sizes_in_headers() {
        let long = |n: u32| n.to_le_bytes();
        let member = |flags: u8, packed: u32, content: u32| {
            [&b"PK\x03\x04\x14\0"[..], &[flags, 0, 8, 0], b"........", &long(packed), &long(content), b"\x01\0\0\0a"]
                .concat()
        };
        let mut file = b"something in front".to_vec();
        let front = file.len();
        file.extend(member(0, 100, 250));
        file.extend([b'x'; 100]);
        let second = file.len();
        file.extend(member(8, 0, 0)); // the directory knows it
        file.extend([b'y'; 70]);
        let third = file.len();
        file.extend(member(0, 100_000, 5)); // more than there is
        let directory = file.len();
        for (at, packed, content) in [(front, 100, 250), (second, 70, 300), (third, 100_000, 5)] {
            let sizes = [long(packed), long(content)].concat();
            let place = long((at - front) as u32);
            let rest = [&[0; 10][..], &sizes, b"\x01\0\x02\0\x03\0", &[0; 8], &place, b"a", b"..", b"..."].concat();
            file.extend([&b"PK\x01\x02\x14\0\x14\0\0\0"[..], &rest].concat());
        }
        let size = file.len() - directory;
        let end = [
            &b"PK\x05\x06\0\0\0\0\x03\0\x03\0"[..],
            &long(size as u32),
            &long((directory - front) as u32),
            b"\x04\0PK!!",
        ];
        file.extend(end.concat());
        let all = members_of_zip(&file);
        assert_eq!(all, [(front, 100, 250), (second, 70, 300), (third, 100_000, 5)]);
        let sizes = |file: &[u8], header: usize, at: usize| sizes_of(file, header, at, &OnceLock::new());
        assert_eq!(sizes(&file, front, front + 31), Some((100, 250)));
        assert_eq!(sizes(&file, second, second + 31), Some((70, 300)));
        assert_eq!(sizes(&file, third, third + 31), None, "that cannot be");
        for n in 0..file.len() {
            _ = members_of_zip(&file[..n]);
            _ = members_of_zip(&file[n..]);
        }
        // three blocks that are not packed; the size at the end only counts if that can be right
        let block = |last: u8| [&[last, 0, 0x80, 0xff, 0x7f][..], &[7; 1 << 15]].concat();
        let blocks = [vec![block(0); 9].concat(), block(1)].concat();
        let gzip = |size: u32| [&b"\x1f\x8b\x08\0\0\0\0\0\0\x0b"[..], &blocks, b"sum!", &long(size)].concat();
        let (thrift, packed) =
            (Thrift { content: 1 << 20, ratio: 10, effort: Effort::Quick }, 10 * (5 + (1 << 15)) + 8);
        for (told, right) in [(10 << 15, true), (1 << 30, false), (5, false)] {
            let found = sizes_by_looking(&gzip(told), 0, 10, thrift).unwrap();
            assert_eq!(found.0, packed);
            assert!(if right { found.1 == told.into() } else { found.1.abs_diff(10 << 15) < 200 }, "{found:?}");
        }
        let png = |colours: u8, interlaced: u8| {
            let head =
                [&b"\x89PNG\r\n\x1a\n\0\0\0\x0dIHDR\0\0\0\x0a\0\0\0\x07"[..], &[8, colours, 0, 0, interlaced], b"crc!"];
            [&b"before"[..], &head.concat(), b"\0\0\0\x28IDATx\x9c", &[9; 38], b"crc!\0\0\0\0IEND"].concat()
        };
        let at = 6 + 8 + 25 + 10;
        for (colours, content) in [(0, 77), (2, 217), (3, 77), (4, 147), (6, 287)] {
            assert_eq!(sizes(&png(colours, 0), at - 2, at), Some((34, content)), "{colours}");
        }
        assert_eq!([sizes(&png(2, 1), at - 2, at), sizes(&png(9, 0), at - 2, at)], [None; 2]);
        let cut = &png(2, 0)[..at + 20];
        assert_eq!(sizes(cut, at - 2, at), Some((20, 217)), "as far as it goes");
    }

    #[test]
    fn where_streams_begin() {
        let mut file = vec![0u8; 100];
        let member = b"PK\x03\x04\x14\0\0\0\x08\0........ssssuuuu\x05\0\x02\0name.xx";
        file.extend(member);
        let first = file.len();
        file.extend(vec![b'x'; 40]);
        file.extend(b"\x1f\x8b\x08\x08tttt\0\0a name\0");
        let second = file.len();
        file.extend(b"..x\x9cstream\r\nH\x89 but H\x89 not here IDAT\x18\x57.");
        let mut found = Vec::new();
        find_streams(&file, 0..file.len(), &mut found);
        assert!(found.iter().all(|(header, at, gif)| header < at && gif.is_none()));
        let begins = |found: &[(usize, usize, Option<(u64, u64)>)]| found.iter().map(|x| x.1).collect::<Vec<usize>>();
        let of = |what: &[u8]| file.windows(what.len()).position(|w| w == what).unwrap() + what.len();
        assert_eq!(begins(&found), [first, second, of(b"x\x9c"), of(b"\r\nH\x89"), of(b"IDAT\x18\x57")]);
        // the same in parts of any size
        for step in [1, 7, 33] {
            let mut again = Vec::new();
            for at in (0..file.len()).step_by(step) {
                find_streams(&file, at..file.len().min(at + step), &mut again);
            }
            assert_eq!(again, found);
        }
        for n in 0..file.len() {
            let mut some = Vec::new();
            find_streams(&file[..n], 0..n, &mut some);
            assert!(some.iter().all(|x| x.1 < n && found.contains(x)));
        }
    }

    /// Half a million headers, and whoever follows one of them comes to the end of the file. Nobody does that for each.
    #[test]
    fn headers_in_headers() {
        let file = b"GIF89a\0\0\0\0\0\0\0!\xfe\xff".repeat(1 << 19);
        let (mut found, since) = (Vec::new(), std::time::Instant::now());
        find_streams(&file, 0..file.len(), &mut found);
        assert!(found.is_empty() && since.elapsed().as_secs() < 5, "{:?}", since.elapsed());
    }

    /// A GIF file somewhere in another one: its pictures come at once, wherever the part ends, and a header inside of it is none.
    #[test]
    fn where_pictures_begin() {
        let mut file = b"GIF, but not here. GIF88a neither".to_vec();
        let header = file.len();
        file.extend(b"GIF89a\x09\0\x05\0\x81..rgbrgbrgbrgb"); // four colours
        file.extend(b"!\xf9\x04....\0!\xfe\x06GIF89a\0"); // two that are no picture, one with a header in it
        let mut wanted = Vec::new();
        for (colours, blocks) in [(0, &[3, 2][..]), (0x81, &[1]), (0, &[])] {
            file.extend([b',', 0, 0, 0, 0, 9, 0, 5, 0, colours]);
            file.extend(vec![b'c'; if colours != 0 { 12 } else { 0 }]);
            let at = file.len();
            file.push(2);
            blocks.iter().for_each(|n| file.extend([&[*n], &vec![b'x'; usize::from(*n)][..]].concat()));
            file.push(0);
            wanted.push((header, at, Some(((file.len() - at - 1) as u64, 45))));
        }
        let end = file.len();
        file.extend(b"; and more");
        for step in [1, 5, 1000] {
            let mut found = Vec::new();
            for at in (0..file.len()).step_by(step) {
                find_streams(&file, at..file.len().min(at + step), &mut found);
            }
            assert_eq!(found, wanted, "{step}");
        }
        // only what is there as a whole
        for n in header..end {
            let mut found = Vec::new();
            find_streams(&file[..n], 0..n, &mut found);
            let there = wanted.iter().filter(|x| x.1 + 1 + x.2.unwrap().0 as usize <= n).count();
            assert_eq!(found, wanted[..there], "{n}");
        }
    }
}
