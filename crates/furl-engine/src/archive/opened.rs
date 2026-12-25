//! What is packed already inside of files: members of ZIP files and of everything that is made like them, GZIP, and streams of zlib in
//! programs, documents and pictures. Nothing can be done with that as it is. So its content comes into the group as well, where it
//! is packed like any other file, or copied from one that has it already, and the packed bytes are made of it again in the end.
//!
//! What to open and how never depends on the number of threads or on time.
use core::arch::x86_64::*;
use core::ops::Range;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use super::earlier::{Knife, Piece};
use super::group::{FilePart, RawBytes};
use super::index::{BETWEEN, MOST_CONTENT, Remake, Repeat};
use super::older::NewPrint;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::{Apart, Buffer, Res, load, trace};
use crate::codec::replay::{self, Rest, Unit};

/// Content that is made and unmade at a time. Larger units take fewer notes, smaller ones more threads.
const UNIT: u64 = 1 << 20;
/// With packers that look for long, a single thread is busy with a megabyte while all others have nothing left to do.
const SMALL_UNIT: u64 = 256 << 10;
/// What is packed to less than this is not worth the trouble.
const LEAST: u64 = 96;
/// In place of the manner of a packer: nobody knows what it does.
const STRANGE: usize = usize::MAX;

/// A stream of DEFLATE in a file.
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
}
impl Stream {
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
                placed.remakes.add(Remake { from: x.from + begin, notes, notes_size: size, ..x.clone() });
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
/// All places in a part of a file where a stream may begin: of its header, and of itself.
fn find_streams(file: &[u8], part: Range<usize>, out: &mut Vec<(usize, usize)>) {
    let mut at = part.start;
    let mut check = |i: usize| {
        if let Some(begin) = stream_at(file, i).filter(|x| *x < file.len()) {
            out.add((i, begin));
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
/// Packed bytes and content of the picture whose first data begin at `at`, as its header has them.
fn sizes_of_png(file: &[u8], at: usize) -> Option<(u64, u64)> {
    let first = at.checked_sub(6)?;
    let from = first.saturating_sub(16 << 10); // colours, descriptions and the like come before
    let begin = file[from..first].windows(8).rposition(|w| w == b"\x89PNG\r\n\x1a\n")? + from;
    let field = |i: usize| file.get(begin + i).copied().map(u64::from);
    let long = |i: usize| (0..4).try_fold(0, |n, k| Some(n << 8 | field(i + k)?));
    let (width, height, depth) = (long(16)?, long(20)?, field(24)?);
    let colours = match field(25)? {
        0 | 3 => 1,
        2 => 3,
        4 => 2,
        6 => 4,
        _ => return None,
    };
    if field(28)? != 0 {
        return None; // several pictures, one finer than the other
    }
    let slices = slices_of_png(file, at);
    let packed: usize = match &slices[..] {
        [] => (long(first - begin - 4)? as usize).min(file.len() - first).saturating_sub(6),
        all => all.iter().map(|s| s.len()).sum::<usize>().saturating_sub(4),
    };
    Some((packed as u64, height.checked_mul(1 + (width * colours * depth).div_ceil(8))?))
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

/// For every stream the one that is looked at first, as its packer most likely did both: in a file with several streams the largest
/// one, as that tells the most, and else one of some files that follow each other.
fn guides_of(streams: &[Stream]) -> Vec<usize> {
    const HANDFUL: usize = 16;
    let size = |i: usize| streams[i].units[0].bytes().end;
    let mut guides: Vec<usize> = heap::list(streams.len());
    let mut alone: Option<(usize, usize)> = None; // the last of them that is a guide, and how many it has to guide
    let mut begin = 0;
    while begin < streams.len() {
        let count = streams[begin..].iter().take_while(|s| s.file == streams[begin].file).count();
        let guide = if count > 1 {
            // the first one of those that are as large
            (begin..begin + count).rev().max_by_key(|&i| size(i)).unwrap_or(begin)
        } else {
            let (guide, left) = alone.filter(|x| x.1 != 0).unwrap_or((begin, HANDFUL));
            alone = Some((guide, left - 1));
            guide
        };
        guides.extend((0..count).map(|_| guide));
        begin += count;
    }
    guides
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
    streams: Vec<Stream>,
    /// Not everything is tried to recognise a packer.
    in_a_hurry: bool,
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
        Self { streams: Vec::new(), in_a_hurry: false, content: 0, room: 0, enough: true, unfinished: None }
    }
}
/// Looks for what is packed in some files of a group. `room`: for contents and notes together. Streams are taken in the order in which
/// they come, as far as there is room. `before`: if the first file goes on in the middle of a stream, and the bytes of it from
/// there up to this part of the file. With `thrift` only the best ones are taken, and how much there is of them in all does not count
/// for `Found::enough`.
pub fn find(
    raw: RawBytes, files: &[FilePart], before: Option<(Unfinished, Vec<u8>)>, room: u64, thrift: Option<Thrift>,
    hands: &Hands,
) -> Res<Found> {
    let unit = if thrift.is_some() { SMALL_UNIT } else { UNIT };
    let Hands { pool, priority, check } = *hands;
    let _span = trace::span("(find)");
    // the files stay where they are until this returns
    let file = |i: usize| unsafe { raw.part(files[i].offset as usize, files[i].size as usize) };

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
    let mut places: Vec<Vec<Spot>> = heap::gather(slices.iter().map(|_| Vec::new()));
    pool.each_of(&mut places, priority, |t, places| {
        check()?;
        let _span = trace::span("find streams");
        let mut found = Vec::new();
        for (i, part) in &slices[t] {
            found.clear();
            find_streams(file(*i), part.clone(), &mut found);
            places.add_each(found.iter().map(|&(header, at)| Spot { file: *i, header, at }));
        }
        Ok(())
    })?;
    let mut places: Vec<Spot> = heap::gather(places.into_iter().flatten());
    if let Some(thrift) = thrift {
        places = the_best_of(places, &file, files.len(), thrift, hands)?;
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
            });
        }
    }
    // One by one: long ones often come one after the other, and whoever got several of them would make all others wait.
    pool.each_of(&mut found, priority, |k, found| {
        check()?;
        let _span = trace::span("follow streams");
        let Spot { file: i, at, .. } = places[k];
        let slices = slices_of_png(file(i), at);
        let mut together = Vec::new();
        slices.iter().for_each(|s| together.add_all(&file(i)[s.clone()]));
        let (units, manner) = (Vec::new(), AtomicUsize::new(0));
        let before = Vec::new();
        let mut stream = Stream { file: i, at, slices, together, units, content: 0, before, manner };
        let (units, more) = replay::follow([stream.data(file(i)), &[]], 0, &[], unit, room);
        // nobody can know after a few bytes
        if let Some(more) = more.filter(|x| stream.slices.is_empty() && (x.at != 0 || file(i).len() - at < 1 << 20)) {
            offer(i, at, Unfinished::new(more, files[i].file_offset + at as u64));
        }
        stream.units = units;
        let packed = stream.packed();
        // what hardly got smaller will not do so now
        if packed >= LEAST && packed < stream.size() / 100 * 97 {
            *found = Some(stream);
        }
        Ok(())
    })?;
    let (mut streams, mut end, mut content): (Vec<Stream>, _, u64) = (Vec::new(), (0, 0), 0);
    let mut enough = true;
    for mut s in first.into_iter().chain(found.into_iter().flatten()) {
        // not what only seems to be one, inside of another
        if (s.file, s.at) < end {
            continue;
        }
        end = (s.file, s.end());
        // notes take a hundredth at most, usually
        let mut left = (room - room / 50).saturating_sub(content + s.before.len() as u64);
        let fits = s.units.iter().take_while(|u| {
            left = left.wrapping_sub(u.size);
            left <= room
        });
        let fits = fits.count();
        if fits < s.units.len() {
            enough = false;
            if s.slices.is_empty() {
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
    Ok(Found { streams, in_a_hurry: thrift.is_some(), content, room, enough, unfinished })
}
/// A place in a file where a stream may begin, and its header.
#[derive(Clone, Copy)]
struct Spot {
    file: usize,
    header: usize,
    at: usize,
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
            *size = sizes_of(file(x.file), x.header, x.at, &directories[x.file]);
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
        let units = self.streams.iter().flat_map(|s| &s.units);
        units.map(|u| u.bytes().end - u.bytes().start).sum()
    }
    /// The content of every stream, as if it was a file.
    fn parts(&self) -> Vec<FilePart> {
        heap::gather(self.streams.iter().map(|s| FilePart { offset: s.content, size: s.size(), file_offset: 0 }))
    }
    /// Nothing but the contents, to see what of them is known already. That takes far less time than notes.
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
            let file = unsafe { raw.part(files[s.file].offset as usize, files[s.file].size as usize) };
            // every unit has its own place
            if u.at == s.before.len() as u64 && !s.before.is_empty() {
                unsafe { to.part(s.content as usize, s.before.len()) }.copy_from_slice(&s.before);
            }
            let content = unsafe { to.part((s.content + u.at) as usize, u.size as usize) };
            if !replay::unpack(s.data(file), u, content) {
                content.fill(0);
            }
            Ok(())
        })?;
        let streams = self.parts();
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
        let parts = self.parts();
        let Self { streams, content, room, in_a_hurry, .. } = self;
        let file = |i: usize| unsafe { raw.part(files[i].offset as usize, files[i].size as usize) };

        let mut own = Buffer::<u8>::new();
        let contents = match behind {
            Some(behind) => &mut behind[..content as usize],
            None => {
                own.resize(content as usize);
                &mut own[..]
            }
        };
        let place = RawBytes::new(contents.as_ptr(), contents.len());
        let to = Apart::new(contents);
        let guides = guides_of(&streams);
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
            if manner == STRANGE || u.size > MOST_CONTENT {
                return; // the content is of no use then
            }
            // every unit has its own place, for its content and for its notes
            if k == 0 && !s.before.is_empty() {
                unsafe { to.part(s.content as usize, s.before.len()) }.copy_from_slice(&s.before);
            }
            let content = unsafe { to.part((s.content + u.at) as usize, u.size as usize) };
            *unsafe { results.at(n) } = replay::note(data, u, content, &mut manner, is_known, in_a_hurry);
        };
        // The packers of those that tell something about others, and of streams with several units: if the beginning is as nobody can foretell, so
        // is the rest.
        let leads = |i: usize| guides[i] == i || streams[i].units.len() > 1;
        let mut leaders: Vec<usize> = heap::gather((0..streams.len()).filter(|i| leads(*i)));
        leaders.sort_by_key(|i| core::cmp::Reverse(streams[*i].units[0].size));
        pool.each(leaders.len(), priority, |t| {
            check()?;
            let _span = trace::span("recognise");
            let s = &streams[leaders[t]];
            let manner = replay::recognise(s.data(file(s.file)), &s.units[0], 0, in_a_hurry);
            s.manner.store(manner.unwrap_or(STRANGE), Ordering::Relaxed);
            Ok(())
        })?;
        for (i, &guide) in guides.iter().enumerate().filter(|(i, _)| !leads(*i)) {
            let manner = manner_of(guide).load(Ordering::Relaxed);
            manner_of(i).store(if manner == STRANGE { 0 } else { manner }, Ordering::Relaxed);
        }
        let mut tasks: Vec<usize> = heap::gather(0..all.len());
        tasks.sort_by_key(|n| core::cmp::Reverse(streams[all[*n].0].units[all[*n].1].size));
        pool.each(tasks.len(), priority, |t| {
            check()?;
            let _span = trace::span("take notes");
            take_notes(tasks[t], leads(all[tasks[t]].0));
            Ok(())
        })?;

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
        for (n, (&(i, k), notes)) in all.iter().zip(notes).enumerate() {
            let (s, u) = (&streams[i], &streams[i].units[k]);
            let from = s.content + u.at;
            let Some(notes) = notes else {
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
            let bytes = u.bytes();
            let size = bytes.end - bytes.start;
            let (begin, slices) = s.place(bytes);
            let x = Remake {
                to: files[s.file].offset + begin as u64,
                size,
                slices,
                from,
                content: u.size,
                window: u.window.len() as u64,
                ..Default::default()
            };
            batch.units.add((x, notes));
        }
        (batch.contents, batch.own, batch.streams) = (place, own, parts);
        Ok(if batch.is_empty() { Batch::default() } else { batch })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let (thrift, packed) = (Thrift { content: 1 << 20, ratio: 10 }, 10 * (5 + (1 << 15)) + 8);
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
        assert!(found.iter().all(|(header, at)| header < at));
        let begins = |found: &[(usize, usize)]| found.iter().map(|x| x.1).collect::<Vec<usize>>();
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
}
