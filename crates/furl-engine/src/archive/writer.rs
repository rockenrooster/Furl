//! Writes an archive of Furl's own kind: reads files, cuts them into groups, has these packed and puts everything into its
//! place.
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

use super::classify::{Survey, count_words};
use super::container::{
    Container, HEADER_SIZE, Header, block_context, corrupt, index_context, join_halves, read_index, stored_size,
};
use super::crypto::Cipher;
use super::earlier::{Earlier, Knife, Piece};
use super::encode::encode_group;
use super::group::{FilePart, GROUP_SIZES, Job, Owner, PATIENCE, RawBytes, RawGroup, pack_in_parts};
use super::index::{Group, Index, Item, LATEST_VERSION, MOST_RAW, Remake, Repeat, Vintage};
use super::io::{self, File, Found, FrontToBack, Mapping, NewFile, There, View};
use super::ledger::FIRST_DATA;
use super::older::{Compared, Hands as Comparing, MOST_PARTS, NewPart, NewPrint, Older, Print, SHORTEST, STEP, beside};
use super::opened::{self, Batch, Hands, Opened, Placed, Thrift, Unfinished};
use super::other::content_of_zip;
use super::progress::Status;
use super::repeats::{Pair, RepeatFinder, Window, keep_in_step};
use super::tar;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::hash::{HASH_LEAF, hash_combine, hash_leaf};
use crate::base::heap::{self, Roomy};
use crate::base::memory::{Arena, Stock, goodbye};
use crate::base::per_thread::PerThread;
use crate::base::pool::{Pool, Priority, attempt, lock, wait};
use crate::base::{Apart, Buffer, Fault, Res, trace};
use crate::codec::replay::Effort;
use crate::codec::text::words::WordCounter;
use crate::*;

/// Big files are read in slices, a multiple of `HASH_LEAF`.
const SLICE: usize = 4 << 20;
const LEAF: u64 = HASH_LEAF as u64;

/// Files of one type next to each other, and similar names together, so that alike data shares blocks and windows.
/// Compared like names on the disk, by letters of 16 bits: archives depend on it.
fn sort_key(f: &Found) -> Vec<u16> {
    let name = f.name.rsplit('/').next().unwrap_or("");
    let extension = name.rfind('.').filter(|&dot| dot != 0).map_or("", |dot| &name[dot + 1..]);
    let mut key: Vec<u16> = extension.encode_utf16().chain([1]).chain(f.name.encode_utf16()).collect();
    io::lower_wide(&mut key);
    key
}

#[derive(Default)]
struct Source {
    found: Found,
    /// In the stream.
    start: u64,
    /// Content hashes.
    leaves: Vec<AtomicU64>,
    /// Bytes actually there.
    read: AtomicU64,
    /// There was less than expected.
    shorter: AtomicBool,
    failed: AtomicBool,
    /// True size, when it is more than the folder listing said.
    larger: AtomicU64,
    /// Where an earlier version has the same content in the stream, plus 1: then that is where this file lies as well.
    whole: AtomicU64,
}
impl Source {
    fn failed(&self) -> bool {
        self.failed.load(Ordering::Acquire)
    }
    /// Whatever goes wrong in here, nobody is to believe that a file is in the archive when a part of it is not. `until`: all
    /// before that must have been read, unless there was a reason, which is known then.
    fn is_complete(&self, until: u64) -> Res {
        let excused = self.failed() || self.shorter.load(Ordering::Relaxed);
        if excused || self.read.load(Ordering::Relaxed) == until {
            return Ok(());
        }
        let what = crate::PART_SKIPPED;
        Err(Error::new(Errc::Io, what, &self.found.source).into())
    }
}

/// A part of a file in a group.
struct PartRef {
    source: usize,
    /// In the group.
    offset: u64,
    size: u64,
    file_offset: u64,
}

/// Cuts the stream into groups, one after the other. A file may continue in the next one, at the border of a hash leaf.
#[derive(Clone, Copy)]
struct Cutter<'a> {
    sources: &'a [Source],
    /// The files that are still to come, and where the first of them goes on.
    order: &'a [usize],
    at: u64,
    /// Archives with versions remember pieces of large files, and pieces end at every multiple of `STEP`. If groups end there as well, the next version finds all pieces again, however it divides the files.
    keeps_versions: bool,
}
impl Cutter<'_> {
    fn is_done(&self) -> bool {
        self.order.is_empty()
    }
    /// The next parts of a group that has `fill` bytes and may have `most`. Once there are `enough` more, no other file begins.
    fn take(&mut self, mut fill: u64, most: u64, enough: u64) -> Vec<PartRef> {
        let mut parts = Vec::new();
        let begin = fill;
        while let Some((&source, rest)) = self.order.split_first() {
            let size = self.sources[source].found.size;
            if self.at == 0 && fill - begin >= enough {
                break;
            }
            if self.at < size {
                // small files are not torn apart
                if fill >= most || (self.at == 0 && fill != 0 && fill + size > most && size <= most / 4) {
                    break;
                }
                // on to the end of a leaf, so that every file has one part in a group
                let mut end = (self.at + (most - fill).next_multiple_of(LEAF)).min(size);
                if self.keeps_versions && end < size {
                    let even = end / STEP * STEP;
                    if even > self.at {
                        end = even;
                    } else if fill != 0 {
                        break; // the next group has room for more of it
                    }
                }
                let n = end - self.at;
                parts.add(PartRef { source, offset: fill, size: n, file_offset: self.at });
                self.at += n;
                fill += n;
            }
            if self.at >= size {
                (self.order, self.at) = (rest, 0);
            }
        }
        parts
    }
}

/// What a group is made of, as far as it is known before it is packed.
struct Loaded {
    /// Its place in the stream.
    start: u64,
    size: u64,
    /// The same with what has been opened, and how much that is.
    held: u64,
    opened: u64,
    remakes: Vec<Remake>,
    /// What is not coded, because it is made again or is of no use. Sorted by target.
    holes: Vec<Repeat>,
    /// Whether no other one comes after it.
    last: bool,
    memory: Memory,
    parts: Vec<FilePart>,
    survey: Survey,
    repeats: Option<RepeatFinder>,
    /// What earlier groups have already.
    far: Vec<Repeat>,
    /// What an archive that keeps versions is to remember of it: pieces that are its own, and those with something of other groups in them.
    prints: [Vec<NewPrint>; 2],
    /// If only samples of it have been seen so far: the words in them, ...
    words: Vec<WordCounter>,
    /// ... and whose checksums are still to be made.
    unread: Option<Unread>,
}
enum Memory {
    Own(Buffer<u8>),
    /// The inside of one big file. Unless its contents are read later on, the handle that keeps others from changing it.
    There(View, Option<File>),
}
impl Default for Memory {
    fn default() -> Self {
        Memory::Own(Buffer::new())
    }
}
impl Memory {
    fn ptr(&self) -> *const u8 {
        match self {
            Memory::Own(raw) => raw.ptr(),
            Memory::There(view, _) => view.data(),
        }
    }
}
struct Unread {
    file: File,
    source: usize,
    first_leaf: usize,
}

/// A group on its way into the archive. The next one starts before it is complete, and where the payload of that one goes
/// is only known at the end of this one: until then its blocks wait in memory.
struct Flight {
    /// In the stream, and among all that groups have.
    start: u64,
    held: u64,
    alone: bool,
    last: bool,
    landing: Mutex<Landing>,
    /// So that the next one can start.
    nearly_done: Arc<Signal>,
    /// Threads that let go of its memory.
    letting_go: Arc<Mutex<Vec<JoinHandle<()>>>>,
}
#[derive(Default)]
struct Landing {
    /// Where its payload begins.
    at: Option<u64>,
    /// Blocks, by their place from the beginning of the payload.
    waiting: Vec<(u64, Buffer<u8>)>,
}
#[derive(Default)]
struct Signal(Mutex<bool>, Condvar);
impl Signal {
    fn give(&self) {
        *lock(&self.0) = true;
        self.1.notify_all();
    }
    fn wait(&self) {
        let mut given = lock(&self.0);
        while !*given {
            given = wait(&self.1, given);
        }
    }
}
impl Flight {
    /// Whoever is the last to need something of a group only starts to let go of it: that can take a long time for a mapped
    /// file, and work may be waiting for that thread. The group after the next one can use the memory again.
    fn owner(&self, memory: impl Send + Sync + 'static, all: bool) -> Arc<Owner> {
        let (last, signal, threads) = (self.last, self.nearly_done.clone(), self.letting_go.clone());
        Owner::new(move || {
            let memory = Arc::new(Mutex::new(Some(memory)));
            let mine = memory.clone();
            let let_go = move || {
                let _span = trace::span("(let go)");
                let _goodbye = last.then(goodbye);
                drop(lock(&mine).take());
            };
            // without memory for another thread it goes right here
            if let Ok(thread) = std::thread::Builder::new().name("furl let go".into()).spawn(let_go) {
                lock(&threads).push(thread);
            }
            if all {
                signal.give();
            }
        })
    }
}
impl Drop for Flight {
    fn drop(&mut self) {
        for thread in lock(&self.letting_go).drain(..) {
            let _ = thread.join();
        }
    }
}

/// The file that is being made. Many threads fill it at once, before its size is known. It grows by a window at a time and
/// is cut to size in the end.
pub struct Output {
    windows: Mutex<Windows>,
    /// Instead of further windows.
    in_order: OnceLock<FrontToBack>,
    to: Place,
    /// Where the archive begins.
    start: u64,
}
pub enum Place {
    /// Takes the place of what was there when it is complete.
    New(NewFile),
    /// The archive itself, behind all that it has.
    Same(Arc<File>),
}
#[derive(Default)]
struct Windows {
    open: BTreeMap<u64, Arc<WindowMap>>,
    /// Everything before this has been mapped at some time.
    end: u64,
    unmapped: bool,
}
struct WindowMap {
    map: Mapping,
    filled: AtomicU64,
}
const WINDOW: u64 = 16 << 20;
impl Output {
    fn new(target: &Path, start: u64) -> Res<Self> {
        let to = Place::New(NewFile::new(target)?);
        Ok(Self { windows: Mutex::default(), in_order: OnceLock::new(), to, start })
    }
    /// Goes on in a file from a position on.
    fn behind(file: Arc<File>, end: u64) -> Self {
        // Mapped, it would have to grow by whole windows, and when the power fails nobody knows which of them have reached the disk.
        let windows = Mutex::new(Windows { unmapped: true, ..Default::default() });
        Self { windows, in_order: FrontToBack::new(end).into(), to: Place::Same(file), start: 0 }
    }
    fn file(&self) -> &File {
        match &self.to {
            Place::New(new) => new.file(),
            Place::Same(file) => file,
        }
    }
    fn target(&self) -> &Path {
        match &self.to {
            Place::New(new) => new.target(),
            Place::Same(file) => file.path(),
        }
    }
    fn write_fault(&self) -> Fault {
        io::error_of(io::WRITE_FAULT, self.target()).into()
    }
    /// Waits until everything has been written to the file, though not to the disk. Nothing can come after that.
    pub fn settle(self) -> Res<Place> {
        let fault = self.write_fault();
        drop(self.windows);
        if self.in_order.get().is_some_and(|x| !x.settle()) { Err(fault) } else { Ok(self.to) }
    }
    pub fn put_early(&self, mut at: u64, mut data: &[u8]) -> Res {
        while !data.is_empty() {
            let w = at / WINDOW;
            let n = (data.len() as u64).min((w + 1) * WINDOW - at);
            let part = data.split_off(..n as usize).unwrap();
            match self.window(w) {
                Some(window) => {
                    // every byte is written once
                    if !unsafe { window.map.put(at - w * WINDOW, part) } {
                        return Err(self.write_fault());
                    }
                    if window.filled.fetch_add(n, Ordering::AcqRel) + n == WINDOW {
                        lock(&self.windows).open.remove(&w);
                    }
                }
                None => unsafe { self.in_order.get().unwrap().write(self.file(), at, part, false) }?,
            }
            at += n;
        }
        Ok(())
    }
    /// None when the file cannot or should not be mapped there, or when the disk has no room for a whole window: it may still
    /// have enough for the archive.
    fn window(&self, w: u64) -> Option<Arc<WindowMap>> {
        let mut s = lock(&self.windows);
        if let Some(window) = s.open.get(&w) {
            return Some(window.clone());
        }
        if !s.unmapped
            && let Ok(Some(map)) = Mapping::for_writing(self.file(), w * WINDOW, WINDOW, false)
        {
            let window = Arc::new(WindowMap { map, filled: AtomicU64::new(0) });
            s.end = s.end.max(w + 1);
            s.open.insert(w, window.clone());
            return Some(window);
        }
        s.unmapped = true;
        // what belongs before the last window that did work goes to the file directly
        let first = self.start + HEADER_SIZE as u64;
        self.in_order.get_or_init(|| FrontToBack::new(first.max(s.end * WINDOW)));
        None
    }
}

/// What the threads that work on groups share.
struct Works<'a> {
    pool: &'a Pool,
    /// Threads that mostly wait for the disk, while those of the pool pack the group before. Made for the second one.
    readers: OnceLock<Pool>,
    options: &'a CreateOptions,
    status: &'a Status,
    stop: &'a StopToken,
    out: Output,
    cipher: Option<Arc<Cipher>>,
    /// If the archive keeps versions, what it has from earlier ones.
    older: Option<&'a Older<'a>>,
    /// Of the tasks of all groups.
    space: Stock<Arena>,
    /// What has been in the groups so far. None as long as there is only one.
    earlier: Mutex<Option<Earlier>>,
    /// The file that goes on in the next group, up to where it has been read, and the stream that it is in the middle of.
    unfinished: Mutex<Option<(usize, u64, Unfinished)>>,
    /// The last group had more packed files than one can have open.
    is_full: AtomicBool,
    /// Something that could be read once and then not any more.
    lost: Mutex<Option<Error>>,
    errors: Mutex<HashMap<usize, Error>>,
}

pub struct Writer<'a> {
    works: Works<'a>,
    header: Header,
    /// Changes an archive that is there already.
    updates: bool,
    pub index: Index,
    /// In the file, where the archive may have something in front of it.
    position: u64,
    stream: u64,
    /// The end of what all groups have, see `Group::held`.
    held: u64,
    /// See `Loaded`.
    prints: [Vec<Print>; 2],
}
/// What a writer has made, for whoever finishes the archive in another way.
pub struct Written {
    pub out: Output,
    pub header: Header,
    pub cipher: Option<Arc<Cipher>>,
    pub groups: Vec<Group>,
    pub items: Vec<Item>,
    /// Of pieces that are a group's own, and of those with something of other groups in them.
    pub prints: [Vec<Print>; 2],
    /// Where it goes on, in the file, in the stream, and among all that groups have.
    pub position: u64,
    pub stream: u64,
    pub held: u64,
}

/// What `Writer::add()` found out about the files.
#[derive(Default)]
struct Outcome {
    /// Files that are larger than their folder said.
    again: Vec<Found>,
    /// The name in the archive lets a snapshot keep the previous copy even if a source was renamed.
    skipped: Vec<(Skipped, String)>,
}

impl<'a> Writer<'a> {
    /// `front`: what comes before the archive.
    pub fn new(
        target: &Path, options: &'a CreateOptions, status: &'a Status, pool: &'a Pool, stop: &'a StopToken,
        old: Option<&Header>, front: &[u8],
    ) -> Res<Self> {
        let start = front.len() as u64;
        let out = Output::new(target, start)?;
        let (header, cipher) = match old {
            Some(old) => (old.clone(), old.cipher(&options.password)?),
            None => Header::for_new(&options.password)?,
        };
        out.put_early(0, front)?;
        let position = start + HEADER_SIZE as u64;
        Ok(Self::with(out, header, cipher, position, None, options, status, pool, stop, old.is_some()))
    }
    /// For another version of an archive that keeps them, behind everything that is there: `at`, in the file, in the stream, and among
    /// all that groups have. The first one if there is no archive yet; `old` is the header of an ordinary one whose groups it takes over.
    pub fn go_on(
        target: &Path, options: &'a CreateOptions, status: &'a Status, pool: &'a Pool, stop: &'a StopToken,
        there: Option<(&Container, [u64; 3])>, old: Option<&Header>, older: &'a Older<'a>,
    ) -> Res<Self> {
        if let Some((c, [position, stream, held])) = there {
            let out = Output::behind(c.file.clone(), position);
            let (header, cipher) = (c.header.clone(), c.cipher.clone());
            let w = Self::with(out, header, cipher, position, Some(older), options, status, pool, stop, true);
            return Ok(Self { stream, held, ..w });
        }
        let mut w = Self::new(target, options, status, pool, stop, old, &[])?;
        // header and pages come last
        w.works.out.put_early(HEADER_SIZE as u64, &[0; FIRST_DATA as usize - HEADER_SIZE])?;
        w.position = FIRST_DATA;
        w.works.older = Some(older);
        Ok(w)
    }
    #[expect(clippy::too_many_arguments)]
    fn with(
        out: Output, header: Header, cipher: Option<Arc<Cipher>>, position: u64, older: Option<&'a Older<'a>>,
        options: &'a CreateOptions, status: &'a Status, pool: &'a Pool, stop: &'a StopToken, updates: bool,
    ) -> Self {
        let (earlier, lost, errors) = (Mutex::new(None), Mutex::new(None), Mutex::default());
        Self {
            works: Works {
                readers: OnceLock::new(),
                pool,
                options,
                status,
                stop,
                out,
                cipher,
                older,
                space: Stock::new(),
                earlier,
                unfinished: Mutex::new(None),
                is_full: AtomicBool::new(false),
                lost,
                errors,
            },
            header,
            updates,
            index: Index::default(),
            position,
            stream: 0,
            held: 0,
            prints: Default::default(),
        }
    }
    pub fn stop_here(self) -> Written {
        let Self { works: Works { out, cipher, .. }, header, index, prints, position, stream, held, .. } = self;
        Written { out, header, cipher, groups: index.groups, items: index.items, prints, position, stream, held }
    }

    /// Takes a group over from another archive as it is. It must be encrypted with the same key.
    pub fn keep(&mut self, from: &Container, g: &Group) -> Res {
        // nobody comes near this by honest means, and what is added behind it could not be read any more
        if g.end().max(g.held_end()) > MOST_RAW / 2 {
            return Err(corrupt(from.file.path()));
        }
        let size = stored_size(g, self.header.encrypted);
        let mut buffer = Buffer::new();
        let mut at = 0;
        while at < size {
            if self.works.stop.stopped() {
                return Err(Fault::Cancelled);
            }
            buffer.resize((size - at).min(16 << 20) as usize);
            if from.file.read(from.start + g.at + at, &mut buffer, false)? != buffer.len() {
                return Err(corrupt(from.file.path()));
            }
            self.works.out.put_early(self.position + at, &buffer)?;
            at += buffer.len() as u64;
        }
        self.index.groups.add(Group { at: self.position - self.works.out.start, ..g.copy() });
        self.position += size;
        self.stream = self.stream.max(g.end());
        self.held = self.held.max(g.held_end());
        self.works.status.bytes_packed.store(self.position, Ordering::Relaxed);
        Ok(())
    }

    /// Reads, encodes and writes files; adds their items to the index. Returns that part of it, packed.
    pub fn add(&mut self, found: Vec<Found>, mut skipped: impl FnMut(Skipped, String)) -> Res<Vec<u8>> {
        let mut found = found;
        for second_try in [false, true] {
            let (outcome, items) = self.add_once(found, second_try)?;
            for (problem, name) in outcome.skipped {
                skipped(problem, name);
            }
            if let Some(items) = items {
                return Ok(items);
            }
            found = outcome.again;
        }
        unreachable!("sizes are only checked once")
    }

    fn add_once(&mut self, found: Vec<Found>, second_try: bool) -> Res<(Outcome, Option<Vec<u8>>)> {
        let _span = trace::span("(plan and go)");
        let works = &self.works;
        let mut sources: Vec<Source> = Vec::new();
        for f in found {
            if f.folder {
                let (path, modified, attributes) = (f.name, f.modified, f.attributes);
                self.index.items.add(Item { path, folder: true, modified, attributes, ..Default::default() });
            } else {
                sources.add(Source { found: f, ..Default::default() });
            }
        }
        // Folder listings can be behind, for example when a file was written through another of its names. Nothing would read a
        // file that seems to be empty, so ask again.
        let mut empty: Vec<&mut Source> = heap::gather(sources.iter_mut().filter(|s| s.found.size == 0));
        let mut parts: Vec<&mut [&mut Source]> = heap::gather(empty.chunks_mut(128));
        works.pool.each_of(&mut parts, Priority::Normal, |_, part| {
            io::refresh(part.iter_mut().map(|s| &mut s.found));
            Ok(())
        })?;
        // One that has gone since then, for example with its drive, would pass for empty, as nobody reads it. Then its last backup could be deleted.
        for (i, s) in sources.iter().enumerate().filter(|(_, s)| s.found.size == 0 && s.found.unsure) {
            if let Err(e) = s.found.open() {
                works.fail(s, i, e);
            }
        }

        let bytes: u64 = sources.iter().map(|s| s.found.size).sum();
        let level = works.options.level;
        let no_larger_than =
            |limit: &AtomicU64| bytes <= (sources.len() as u64).saturating_mul(limit.load(Ordering::Relaxed));
        let small = no_larger_than(&PATIENCE.file);
        let much =
            level == Level::Balanced && !small && bytes > most_in_one(bytes, false) && no_larger_than(&PATIENCE.folder);
        let few = bytes <= PATIENCE.few.load(Ordering::Relaxed);
        let thorough = level >= Level::Maximum || much || (level == Level::Balanced && (small || few));

        let mut order: Vec<(Vec<u16>, usize)> =
            heap::gather(sources.iter().enumerate().map(|(i, s)| (sort_key(&s.found), i)));
        order.sort_unstable();
        let order: Vec<usize> = heap::gather(order.into_iter().map(|(_, i)| i));

        let (first, first_held) = (self.stream, self.held);
        for &i in &order {
            let s = &mut sources[i];
            s.start = self.stream;
            s.leaves = heap::gather((0..s.found.size.div_ceil(LEAF)).map(|_| AtomicU64::default()));
            self.stream += s.found.size;
        }
        // whether it takes more than one group; these may have something in common
        let room = if thorough { GROUP_SIZES.thorough.load(Ordering::Relaxed) } else { most_together() };
        let several = works.older.is_some()
            || bytes > most_in_one(bytes, thorough)
            || (level >= Level::Maximum && bytes + works.packed_contents(&sources)? > room);
        if several && (level != Level::Store || works.older.is_some()) && lock(&works.earlier).is_none() {
            let mut earlier = Earlier::new(bytes)?;
            earlier.has_begun(works.older.iter().flat_map(|x| x.groups()).map(|g| g.held));
            *lock(&works.earlier) = Some(earlier);
        }

        let sources = &sources[..];
        let again = works.older.is_some() && sources.iter().any(|s| s.found.made.is_some() && s.found.older.is_some());
        let cutter = Mutex::new((
            Cutter { sources, order: &order, at: 0, keeps_versions: works.older.is_some() },
            first,
            first_held,
        ));
        let (index, position, held_end) = (&mut self.index, &mut self.position, &mut self.held);
        let prints = &mut self.prints;
        let encrypted = works.cipher.is_some();
        // Everything about the files is known once the last of them has been read.
        let collect = |items: &mut Vec<Item>| -> Res<Outcome> {
            let mut outcome = Outcome::default();
            for &i in &order {
                let s = &sources[i];
                let larger = s.larger.load(Ordering::Relaxed);
                if larger != 0 {
                    outcome.again.add(Found { size: larger, ..s.found.clone() });
                    continue;
                }
                if s.failed() {
                    let reason = lock(&works.errors).remove(&i).unwrap_or_default();
                    outcome.skipped.add((Skipped { path: s.found.source.clone(), reason }, s.found.name.clone()));
                    continue;
                }
                let read = s.read.load(Ordering::Relaxed);
                s.is_complete(s.found.size)?;
                let leaves = s.leaves[..read.div_ceil(LEAF) as usize].iter();
                let leaves: Vec<u64> = heap::gather(leaves.map(|x| x.load(Ordering::Relaxed)));
                if let Some(made) = &s.found.made {
                    made.has_leaves(&leaves);
                }
                items.add(Item {
                    path: s.found.name.clone(),
                    folder: false,
                    size: read,
                    modified: s.found.modified,
                    attributes: s.found.attributes,
                    checksum: if read != 0 { hash_combine(&leaves, read) } else { 0 },
                    start: s.whole.load(Ordering::Relaxed).checked_sub(1).unwrap_or(s.start),
                });
            }
            if outcome.again.is_empty() {
                // items must come in stream order for the index to be compact
                heap::sort_by_key(items, |x| (!x.folder, if x.folder { 0 } else { x.start }));
            }
            Ok(outcome)
        };
        let load_group = |is_first: bool| {
            // the next group only fills the gaps that the current ones leave
            let priority = if is_first { Priority::Urgent } else { Priority::Background };
            let mut state = lock(&cutter);
            let (cutter, start, held) = &mut *state;
            let (left, check_sizes) = (first + bytes - *start, !second_try);
            let (start_here, held_here) = (*start, *held);
            let group = Reading {
                works,
                start: start_here,
                held: held_here,
                is_first,
                left,
                sources,
                thorough,
                much,
                few,
                several,
                check_sizes,
                again,
                priority,
            };
            let loaded = group.load(cutter)?;
            *start += loaded.size;
            *held += loaded.size + loaded.opened;
            Ok(loaded)
        };
        let pack_items = |index: &mut Index| {
            let mut plain = ByteWriter::new();
            if works.older.is_none() {
                index.serialize_items(&mut plain);
            }
            plain.into_data()
        };
        std::thread::scope(|scope| -> Res<(Outcome, Option<Vec<u8>>)> {
            let pack = |scope, plain: Vec<u8>| {
                Aside::new(scope, move || {
                    let _span = trace::span("pack items");
                    pack_in_parts(&plain, works.pool)
                })
            };
            type Up<'s> = (Arc<Flight>, Aside<'s, Group>);
            let mut flights: VecDeque<Up> = VecDeque::new();
            let land = |flights: &mut VecDeque<Up>, index: &mut Index, position: &mut u64| -> Res {
                let Some((flight, group)) = flights.pop_front() else { return Ok(()) };
                let mut group = group.get()?;
                (group.start, group.held) = (flight.start, flight.held);
                group.at = *position - works.out.start;
                *position += stored_size(&group, encrypted);
                works.status.bytes_packed.store(*position, Ordering::Relaxed);
                // if earlier versions have everything that is in it, nobody is ever going to ask for it
                let is_empty = || group.blocks.is_empty() && group.repeats.iter().all(Repeat::is_hole);
                if works.older.is_none() || !is_empty() {
                    index.groups.add(group);
                }
                drop(flight);
                match flights.front() {
                    Some((next, _)) => works.place(next, *position),
                    None => Ok(()),
                }
            };
            /// Whoever is done here, for whatever reason, needs no more blocks checked.
            struct End<'a>(Option<&'a Older<'a>>);
            impl Drop for End<'_> {
                fn drop(&mut self) {
                    self.0.iter().for_each(|older| older.is_over());
                }
            }
            let _end = End(works.older);
            if let Some(older) = works.older.filter(|_| again) {
                let mut first = Vec::new();
                for s in order.iter().map(|&i| &sources[i].found) {
                    if let (Some(made), Some(before)) = (&s.made, s.older) {
                        first.add_each(
                            older.plan_ahead(before, s.size / LEAF, |leaf| made.as_before(leaf).map(|x| x.0)),
                        );
                    }
                }
                // nobody waits for what comes of it, only for the blocks themselves
                let all = move || older.check_ahead(&first, works.pool.size(), works.stop);
                if Aside::new(scope, all).is_err() {
                    older.nobody_checks();
                }
            }
            let mut late = false;
            let mut outcome = None;
            let mut items = None;
            let mut next = if bytes != 0 { Some(load_group(true)?) } else { None };
            while let Some(mut loaded) = next {
                let mut reading: Option<Aside<Loaded>> = None;
                let (start, held, last) = (loaded.start, loaded.held, loaded.last);
                for (all, new) in prints.iter_mut().zip(core::mem::take(&mut loaded.prints)) {
                    all.add_each(new.into_iter().map(|p| Print { digest: p.digest, at: held + p.at, size: p.size }));
                }
                *held_end = held + loaded.size + loaded.opened;
                // some checksums are only made while the group is packed
                late |= loaded.unread.is_some();
                if last && !late {
                    let all = collect(&mut index.items)?;
                    if all.again.is_empty() {
                        items = Some(pack(scope, pack_items(index))?);
                    }
                    outcome = Some(all);
                } else if !last {
                    reading = Some(Aside::new(scope, || load_group(false))?);
                }
                // In its last phase a group has not enough to do for all threads: time for the next one.
                if let Some((flight, _)) = flights.back() {
                    flight.nearly_done.wait();
                }
                while flights.len() > 1 {
                    land(&mut flights, index, position)?;
                }
                let landing = Landing { at: flights.is_empty().then_some(*position), waiting: Vec::new() };
                let flight = Arc::new(Flight {
                    start,
                    held,
                    alone: start == first && last,
                    last,
                    landing: Mutex::new(landing),
                    nearly_done: Arc::default(),
                    letting_go: Arc::default(),
                });
                let mine = flight.clone();
                let group = Aside::new(scope, move || {
                    /// Nobody waits for a group that has failed.
                    struct Tell(Arc<Signal>);
                    impl Drop for Tell {
                        fn drop(&mut self) {
                            self.0.give();
                        }
                    }
                    let _tell = Tell(mine.nearly_done.clone());
                    works.encode(&mine, loaded, sources, [small, thorough, much])
                })?;
                flights.push_back((flight, group));
                next = reading.map(Aside::get).transpose()?;
            }
            while !flights.is_empty() {
                land(&mut flights, index, position)?;
            }
            let outcome = match outcome {
                Some(outcome) => outcome,
                None => {
                    let all = collect(&mut index.items)?;
                    if all.again.is_empty() {
                        items = Some(pack(scope, pack_items(index))?);
                    }
                    all
                }
            };
            let items = items.map(Aside::get).transpose()?;
            Ok((outcome, items))
        })
    }

    /// `items`: that part of the index, packed. `there`: what is to become of an archive that has the name. Returns the size of the archive and where it is.
    pub fn finish(self, items: Vec<u8>, there: There, options: &CreateOptions) -> Res<(u64, PathBuf)> {
        let _span = trace::span("finish");
        let Self { works, mut header, updates, index, position, .. } = self;
        let Works { status, stop, out, cipher, pool, .. } = works;
        status.phase(Phase::Finishing);
        let mut packed;
        {
            let _span = trace::span("(pack index)");
            let mut plain = ByteWriter::new();
            (header.version, header.program) = (LATEST_VERSION, VERSION_NUMBER);
            #[cfg(test)]
            let index = tests::perhaps_wrong(index);
            index.serialize_groups(&mut plain, header.version);
            packed = join_halves(&pack_in_parts(plain.data(), pool)?, &items, header.version);
        }
        header.index_at = position - out.start;
        header.index_size = packed.len() as u64;
        if let Some(cipher) = &cipher {
            header.index_size += Cipher::OVERHEAD as u64;
            let mut sealed = heap::filled(0, packed.len() + Cipher::OVERHEAD);
            cipher.seal(&packed, &index_context(&header), &mut sealed)?;
            packed = sealed;
        }
        header.index_check = hash_leaf(&packed, 0);
        out.put_early(position, &packed)?;
        out.put_early(out.start, &header.pack())?;
        let total = position + packed.len() as u64;
        let out_start = out.start;
        let Place::New(new) = out.settle()? else { unreachable!("an index goes into a new file") };
        new.file().set_size(total)?;
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        can_be_opened(&new, out_start, cipher.as_deref(), stop)?;
        #[cfg(test)]
        super::tests::perhaps_spoil(new.file(), stop);
        if options.prove {
            pool.trim_memory();
            super::prove(&new, options, status, stop)?;
        }
        let _span = trace::span("(close and rename)");
        // the old content comes from where it came from
        let mark = if updates { io::web_mark(new.target()) } else { Vec::new() };
        let place = new.put_in_place(&mark, there)?;
        status.bytes_packed.store(total, Ordering::Relaxed);
        pool.trim_memory();
        Ok((total, place))
    }
}

/// Before an archive takes its place: reads what stands in the file as everybody will who opens it, but without any leniency. A mistake of the packer that makes that impossible
/// must never look like success, nor cost an older archive.
fn can_be_opened(new: &NewFile, start: u64, cipher: Option<&Cipher>, stop: &StopToken) -> Res {
    let _span = trace::span("(read it again)");
    let file = new.file();
    let read = || {
        let mut head = [0; HEADER_SIZE];
        let got = file.read_at(start, &mut head)?;
        read_index(file, start, &Header::unpack(&head[..got], file.path())?, cipher, false, stop)
    };
    match read() {
        Err(Fault::Error(e)) if matches!(e.code, Errc::Corrupt | Errc::NotAnArchive | Errc::WrongPassword) => {
            let detail = crate::NOT_VERIFIED;
            Err(Error::new(Errc::Io, detail, new.target()).into())
        }
        r => r.map(|_| ()),
    }
}

/// A group while it is being filled.
#[derive(Default)]
struct Draft {
    memory: Memory,
    /// Of all files.
    size: usize,
    /// As they should be, and what is there indeed.
    files: Vec<FilePart>,
    there: Vec<FilePart>,
    /// What nobody has read. There are zeros.
    blank: Vec<Repeat>,
    far: Vec<Repeat>,
    near: Vec<Pair>,
    prints: Vec<NewPrint>,
    opened: Opened,
}
/// What comes of a look for something packed in files.
enum Looked {
    Opened(Box<Loaded>),
    /// There is nothing, and nothing has happened. A single big file is still mapped.
    Nothing(Option<(File, View)>),
}
/// Files that consist of streams of DEFLATE for the most part.
#[derive(Clone, Copy)]
enum Packed {
    Zip,
    Gzip,
    /// Pictures packed with LZW: 24 times as many dots, if they move.
    Gif,
    /// Other pictures, and documents.
    Other,
}
impl Packed {
    fn by_name(name: &str) -> Option<Self> {
        let name = name.rsplit('/').next().unwrap_or("");
        Some(match &name.rsplit_once('.')?.1.to_ascii_lowercase()[..] {
            "zip" | "jar" | "apk" | "aar" | "docx" | "xlsx" | "pptx" | "odt" | "ods" | "epub" | "nupkg" | "vsix"
            | "whl" | "xpi" | "crx" | "msix" => Packed::Zip,
            "gz" | "tgz" | "crate" | "svgz" => Packed::Gzip,
            "gif" => Packed::Gif,
            "png" | "pdf" => Packed::Other,
            _ => return None,
        })
    }
}
/// The quick levels leave what is packed as it is.
fn opens_files(level: Level) -> bool {
    level >= Level::Balanced
}
/// How much of the files that are left comes into one group. The direct way takes a little that would be left over along, because that would take
/// as long as much of it; the thorough one would need too much memory.
fn most_in_one(left: u64, thorough: bool) -> u64 {
    let usual = GROUP_SIZES.usual.load(Ordering::Relaxed);
    if left <= usual / 4 * if thorough { 4 } else { 5 } { left } else { usual }
}
/// How much files, contents and notes of a group may take together.
fn most_together() -> u64 {
    GROUP_SIZES.with_copies.load(Ordering::Relaxed) / 4 * 5
}
/// How much of that may have to be coded in the thorough way.
fn most_coded() -> u64 {
    GROUP_SIZES.thorough.load(Ordering::Relaxed) / 4 * 5
}
/// A stream that goes on in the next group has to be followed once more from the last unit on. That is a megabyte of content; if it is so
/// much more than that, because there was no room for it, nobody goes back so far.
const MOST_BEFORE: u64 = 64 << 20;

/// Brings the files of a group into memory and takes a first look at them.
struct Reading<'a> {
    works: &'a Works<'a>,
    /// Where it begins in the stream, and how much comes from there on.
    start: u64,
    left: u64,
    /// The same as `start` among all that groups have.
    held: u64,
    is_first: bool,
    sources: &'a [Source],
    // see `RawGroup`
    thorough: bool,
    much: bool,
    /// There is so little that nobody notices how long it takes.
    few: bool,
    /// Whether there are other groups, which may have the same contents.
    several: bool,
    /// Files that turn out larger than expected are left out and marked as such.
    check_sizes: bool,
    /// There is another version of some of it that says what has not changed. So there is little to pack, and hardly anything else to do than reading and comparing.
    again: bool,
    priority: Priority,
}
impl Reading<'_> {
    fn source(&self, p: &PartRef) -> &Source {
        &self.sources[p.source]
    }
    /// Who reads files. For the first group all threads have to wait anyway.
    fn readers(&self) -> &Pool {
        let (pool, readers) = (self.works.pool, &self.works.readers);
        let count = if self.again { pool.size() } else { pool.size() / 4 }.min(8) as u32;
        if (self.is_first && !self.again) || count == 0 {
            return pool;
        }
        if readers.get().is_none()
            && let Ok(new) = Pool::new(count)
        {
            _ = readers.set(new);
        }
        readers.get().unwrap_or(pool)
    }
    fn files_done(&self, p: &PartRef) {
        let done = p.file_offset + p.size == self.source(p).found.size;
        self.works.status.files_done.fetch_add(done.into(), Ordering::Relaxed);
    }

    /// A stretch of a big file where it lies, instead of a copy. Nobody may change the file until that is done, so files that
    /// others are writing to have to be copied. None if it does not work for whatever reason.
    fn stay(&self, source: usize, at: u64, size: u64) -> Option<(File, View)> {
        let s = &self.sources[source];
        if s.failed() || s.read.load(Ordering::Relaxed) != at {
            return None;
        }
        let file = s.found.open_still().ok()?;
        let now = file.size().ok()?;
        if self.check_sizes && now != s.found.size {
            return None;
        }
        let view = View::of(&file, at, size)?;
        self.works.status.current(&s.found.name);
        Some((file, view))
    }
    /// A group that lies inside one big file. Quick levels only look at samples of it for now. Whoever needs all of a piece
    /// reads it then: to look at everything here would give the system much work with the pages of the view.
    /// `still`: if it has been mapped already.
    fn map(
        &self, p: &PartRef, last: bool, still: Option<(File, View)>, earlier: Option<&mut Earlier>,
    ) -> Res<Option<Loaded>> {
        let (s, size) = (self.source(p), p.size as usize);
        let still = still.or_else(|| self.stay(p.source, p.file_offset, p.size));
        let Some((file, view)) = still else { return Ok(None) };
        let whole = FilePart { offset: 0, size: p.size, file_offset: p.file_offset };
        let survey = Survey::new(&[whole], size, !self.thorough);
        let mut repeats = RepeatFinder::new(size);
        let (mut words, mut far) = (Vec::new(), Vec::new());
        let raw = RawBytes::new(view.data(), size);
        let mut see = || {
            if self.thorough {
                return self.see_everything(raw, s, p, &survey, &repeats);
            }
            self.see_samples(raw, &survey, if earlier.is_some() { None } else { Some(&repeats) }, &mut words)
        };
        match see() {
            Err(Fault::DiskFailed) => return Ok(None),
            other => other?,
        }
        if let Some(earlier) = earlier {
            let Some(pieces) = self.cut_file(&file, p, &earlier.knife)? else { return Ok(None) };
            let again = earlier.find(&pieces, &[whole], self.works.pool, self.priority)?;
            (far, repeats) = (again.far, RepeatFinder::with(size, again.near));
        }
        let first_leaf = (p.file_offset / LEAF) as usize;
        let (unread, still) = if self.thorough {
            (None, Some(file))
        } else {
            (Some(Unread { file, source: p.source, first_leaf }), None)
        };
        s.read.fetch_add(p.size, Ordering::Relaxed);
        self.files_done(p);
        let (memory, parts, repeats) = (Memory::There(view, still), vec![whole], Some(repeats));
        Ok(Some(Loaded { size: p.size, last, memory, parts, repeats, far, words, unread, ..self.nothing(survey) }))
    }
    fn see_everything(&self, raw: RawBytes, s: &Source, p: &PartRef, survey: &Survey, repeats: &RepeatFinder) -> Res {
        let size = raw.len();
        self.works.pool.each(size.div_ceil(SLICE), self.priority, |k| {
            self.works.check()?;
            let _span = trace::span("read");
            let (begin, end) = (k * SLICE, size.min((k + 1) * SLICE));
            io::load_soon(unsafe { raw.ptr().add(begin) }, end - begin);
            for at in (begin..end).step_by(HASH_LEAF) {
                let leaf = unsafe { raw.part(at, HASH_LEAF.min(end - at)) };
                let number = (p.file_offset as usize + at) / HASH_LEAF;
                s.leaves[number].store(hash_leaf(leaf, 0), Ordering::Relaxed);
                unsafe {
                    survey.look(raw.ptr(), at / HASH_LEAF);
                    repeats.sample_all(raw.ptr(), at / HASH_LEAF);
                }
            }
            Ok(())
        })
    }
    /// Looks at samples and counts their words. Prepares the search for repeats if nobody has done that.
    fn see_samples(
        &self, raw: RawBytes, survey: &Survey, repeats: Option<&RepeatFinder>, words: &mut Vec<WordCounter>,
    ) -> Res {
        const BATCH: usize = 4; // stretches whose words are counted together
        let stretches = raw.len().div_ceil(Survey::STRETCH);
        words.clear();
        words.resize_with(stretches.div_ceil(BATCH), WordCounter::default);
        self.works.pool.each_of(words, self.priority, |b, words| {
            self.works.check()?;
            let _span = trace::span("look");
            for s in b * BATCH..stretches.min((b + 1) * BATCH) {
                unsafe { survey.look(raw.ptr(), s) };
                let samples = survey.cells_of(s).flat_map(|c| survey.samples(c).map(move |(at, n)| (c, at, n)));
                let windows: Vec<Window> = samples
                    .map(|(c, at, n)| {
                        let bytes = unsafe { raw.part(at as usize, n) };
                        let x = survey.cells()[c as usize].seen();
                        if x.look.is_text() {
                            count_words(bytes, x, words);
                        }
                        Window { bytes, at }
                    })
                    .collect();
                if let Some(repeats) = repeats {
                    repeats.sample(s, windows.into_iter(), true);
                }
            }
            Ok(())
        })
    }
    /// Reads a part of a big file once and only keeps the fingerprints. None if something cannot be read.
    fn cut_file(&self, file: &File, p: &PartRef, knife: &Knife) -> Res<Option<Vec<Vec<Piece>>>> {
        let slices: Vec<(u64, usize)> = heap::gather(slices_of(p));
        let good = AtomicBool::new(true);
        let mut pieces: Vec<Vec<Piece>> = heap::gather(slices.iter().map(|_| Vec::new()));
        self.works.pool.each_of(&mut pieces, self.priority, |k, pieces| {
            self.works.check()?;
            let _span = trace::span("fingerprints");
            thread_local!(static ROOM: PerThread<Buffer<u8>> = const { PerThread::new() });
            PerThread::with(&ROOM, |room| {
                let (at, size) = slices[k];
                let mut next = p.file_offset + at;
                let read = |to: &mut [u8]| {
                    let got = file.read(next, to, true);
                    next += to.len() as u64;
                    got.is_ok_and(|got| got == to.len())
                };
                if !knife.cut_in_steps(p.offset + at, size, room, pieces, read) {
                    good.store(false, Ordering::Relaxed);
                }
            });
            Ok(())
        })?;
        Ok(good.into_inner().then_some(pieces))
    }

    /// The next group.
    fn load(&self, cutter: &mut Cutter) -> Res<Loaded> {
        const { assert!(HASH_LEAF == Survey::STRETCH && HASH_LEAF == RepeatFinder::STRETCH) };
        let works = self.works;
        let store = works.options.level == Level::Store;
        let mut earlier = lock(&works.earlier);
        let mut earlier = earlier.as_mut().filter(|_| self.several);
        if let Some(earlier) = &mut earlier {
            earlier.begin(self.held);
            if self.thorough || works.older.is_some() || works.is_full.load(Ordering::Relaxed) {
                return self.fill_up(cutter, earlier);
            }
        }
        let before = *cutter;
        let parts = &cutter.take(0, most_in_one(self.left, self.thorough), u64::MAX)[..];
        let last = cutter.is_done();
        let size = size_of_parts(parts);
        let alone = parts.len() == 1 && size as u64 >= GROUP_SIZES.worth_mapping.load(Ordering::Relaxed) && !store;
        let mut still = None;
        if (alone && self.is_worth_opening(parts[0].source)) || (self.thorough && !store) {
            if let Some(earlier) = &mut earlier {
                *cutter = before;
                return self.fill_up(cutter, earlier);
            }
            match self.open_alone(parts, last, alone)? {
                Looked::Opened(loaded) => return Ok(*loaded),
                Looked::Nothing(view) => still = view,
            }
        }
        if alone && let Some(loaded) = self.map(&parts[0], last, still, earlier.as_deref_mut())? {
            return Ok(loaded);
        }
        // Whether the disk allows mappings must not make a difference for the archive, so this group gets the same look as if it
        // was mapped.
        let samples = alone && !self.thorough;
        let opens = opens_files(works.options.level) && !samples;
        let room = most_together().saturating_sub(size as u64);
        let (thrift, room) = self.thrift(size as u64, true).filter(|_| opens).map_or((None, room), |x| {
            let most = x.with_notes().min(room);
            (Some(x), most)
        });
        let behind = if thrift.is_some() { room as usize } else { 0 };
        let mut raw = Buffer::<u8>::with_size(size + behind);
        raw.resize(size);
        raw.clear_slack();
        let planned = planned(parts);
        let mut survey = Survey::new(&planned, size, !self.thorough);
        let mut repeats = (!store && earlier.is_none()).then(|| RepeatFinder::new(size));
        // With what is opened everything is looked at once more, so if there is going to be something, nobody looks now.
        let later = opens && parts.iter().any(|p| Packed::by_name(&self.source(p).found.name).is_some());
        let filling = Filling {
            base: raw.ptr(),
            missing: if samples || store || later {
                Vec::new()
            } else {
                heap::gather((0..size).step_by(HASH_LEAF).map(|at| AtomicU64::new(HASH_LEAF.min(size - at) as u64)))
            },
            survey: &survey,
            repeats: repeats.as_ref(),
        };
        let knife = earlier.as_ref().map(|x| &x.knife);
        let (there, mut pieces) = self.read_parts(parts, &mut raw, Some(&filling), knife, &[], u64::MAX)?;
        let mut words = Vec::new();
        if samples {
            self.see_samples(RawBytes::new(raw.ptr(), size), &survey, repeats.as_ref(), &mut words)?;
        }
        let mut opened = Opened::default();
        if opens {
            let check = || works.check();
            let hands = self.hands(&check);
            let bytes = RawBytes::new(raw.ptr(), size);
            let unfinished = lock(&works.unfinished).take();
            let lead = self.go_on(&parts[0], &there, unfinished.as_ref());
            let found = opened::find(bytes, &there, lead, room, thrift, &[], &hands)?;
            if !found.enough
                && let Some(earlier) = &mut earlier
            {
                // better fewer files than only a part of what is in them
                works.is_full.store(true, Ordering::Relaxed);
                *lock(&works.unfinished) = unfinished;
                self.put_back(parts);
                *cutter = before;
                return self.fill_up(cutter, earlier);
            }
            *lock(&works.unfinished) = self.goes_on(parts, found.unfinished.clone());
            opened.add(found.open(bytes, &there, behind_files(&mut raw, behind), &hands)?);
            opened.batches().for_each(|(batch, _)| batch.sort_out(&mut pieces));
        }
        let (mut far, mut near) = (Vec::new(), Vec::new());
        if let Some(earlier) = &mut earlier {
            let again = earlier.find(&pieces, &there, works.pool, self.priority)?;
            (far, near) = (again.far, again.near);
        }
        if opened.is_empty() && later {
            survey = self.look(RawBytes::new(raw.ptr(), size), &planned, &[], repeats.as_ref())?;
        }
        if !opened.is_empty() {
            let (memory, prints) = (Memory::Own(raw), Vec::new());
            let draft = Draft { memory, size, files: planned, there, blank: Vec::new(), far, near, prints, opened };
            return self.finish(draft, last, earlier);
        }
        if earlier.is_some() {
            repeats = Some(RepeatFinder::with(size, near));
        }
        let (size, memory) = (size as u64, Memory::Own(raw));
        Ok(Loaded { size, last, memory, parts: there, repeats, far, words, ..self.nothing(survey) })
    }
    /// A group without anything in it.
    fn nothing(&self, survey: Survey) -> Loaded {
        Loaded {
            start: self.start,
            size: 0,
            held: self.held,
            opened: 0,
            remakes: Vec::new(),
            holes: Vec::new(),
            last: false,
            memory: Memory::Own(Buffer::new()),
            parts: Vec::new(),
            survey,
            repeats: None,
            far: Vec::new(),
            prints: Default::default(),
            words: Vec::new(),
            unread: None,
        }
    }
    /// Files before `files` in one piece of memory with everything that has been opened in them.
    fn put_together(&self, files: RawBytes, opened: Opened) -> Res<(Buffer<u8>, Placed)> {
        let works = self.works;
        let size = files.len();
        let mut all = Buffer::<u8>::with_size(size + opened.size() as usize);
        all.clear_slack();
        let to = Apart::new(&mut all[..size]);
        const TASK: usize = 4 << 20;
        works.pool.each(size.div_ceil(TASK), self.priority, |t| {
            let n = TASK.min(size - t * TASK);
            unsafe { to.part(t * TASK, n).copy_from_slice(files.part(t * TASK, n)) };
            Ok(())
        })?;
        works.status.bytes_opened.fetch_add(opened.size(), Ordering::Relaxed);
        let placed = opened.place(size as u64, &mut all[size..], works.pool, self.priority)?;
        Ok((all, placed))
    }
    /// `blank`: where there is nothing to see but zeros.
    fn look(&self, raw: RawBytes, files: &[FilePart], blank: &[Repeat], repeats: Option<&RepeatFinder>) -> Res<Survey> {
        // samples will do if there is much of it
        let survey = Survey::new(files, raw.len(), (self.much || !self.thorough) && raw.len() > 128 << 20);
        self.works.pool.each(raw.len().div_ceil(Survey::STRETCH), self.priority, |i| {
            self.works.check()?;
            let (from, to) = (i * Survey::STRETCH, raw.len().min((i + 1) * Survey::STRETCH));
            if repeats.is_none() && beside(blank, from as u64, to as u64).is_empty() {
                survey.is_blank(i);
                return Ok(());
            }
            let _span = trace::span("look");
            unsafe {
                survey.look(raw.ptr(), i);
                if let Some(repeats) = repeats {
                    repeats.sample_all(raw.ptr(), i);
                }
            }
            Ok(())
        })?;
        Ok(survey)
    }
    /// The usual level only looks into a big file if that takes no time, or if its name says that something is packed in there. Images of drives
    /// stay as they are: what is made again cannot be copied, so the next image would have to bring much of it once more.
    fn is_worth_opening(&self, source: usize) -> bool {
        let found = &self.sources[source].found;
        opens_files(self.works.options.level)
            && found.made.is_none()
            && (self.thorough
                || found.size <= PATIENCE.packed.load(Ordering::Relaxed)
                || Packed::by_name(&found.name).is_some())
    }
    /// How much of what is packed in so many bytes of files the usual level opens. `begins`: they are the first ones of the group. No limits for
    /// the highest levels.
    fn thrift(&self, bytes: u64, begins: bool) -> Option<Thrift> {
        let of = |limit: &AtomicU64| limit.load(Ordering::Relaxed);
        let more = if begins && self.is_first { of(&PATIENCE.content) } else { 0 };
        let content = more + bytes / of(&PATIENCE.share).max(1);
        let effort = if self.few { Effort::Normal } else { Effort::Quick };
        let thrift = Thrift { content, ratio: of(&PATIENCE.ratio), effort };
        (self.works.options.level < Level::Maximum).then_some(thrift)
    }
    fn hands<'x>(&'x self, check: &'x (dyn Fn() -> Res + Sync)) -> Hands<'x> {
        Hands { pool: self.works.pool, priority: self.priority, check }
    }
    /// If there is only one group, it can be that there is something packed in its files.
    fn open_alone(&self, parts: &[PartRef], last: bool, alone: bool) -> Res<Looked> {
        let check = || self.works.check();
        let hands = self.hands(&check);
        let size = size_of_parts(parts);
        let most = if self.thorough { most_coded() } else { most_together() };
        let mut room = most.saturating_sub(size as u64);
        let thrift = self.thrift(size as u64, true);
        if let Some(x) = thrift {
            room = room.min(x.with_notes());
        }
        // to look into a big file does not take a copy of it
        let (mut still, mut found) = (None, None);
        if alone {
            still = self.stay(parts[0].source, parts[0].file_offset, parts[0].size);
            if let Some((_, view)) = &still {
                let bytes = RawBytes::new(view.data(), size);
                // a TAR file tells whether there is anything in it that says that it is packed
                let is_packed = |name: &str| Packed::by_name(name).is_some();
                if thrift.is_some() && parts[0].file_offset == 0 && !is_packed(&self.source(&parts[0]).found.name) {
                    match attempt(|| Ok(tar::has_member(unsafe { bytes.all() }, is_packed))) {
                        Err(Fault::DiskFailed) => return Ok(Looked::Nothing(None)),
                        Ok(Some(false)) => return Ok(Looked::Nothing(still)),
                        other => _ = other?,
                    }
                }
                match opened::find(bytes, &planned(parts), None, room, thrift, &[], &hands) {
                    Err(Fault::DiskFailed) => return Ok(Looked::Nothing(None)),
                    Ok(found) if found.is_empty() => return Ok(Looked::Nothing(still)),
                    other => found = Some(other?),
                }
            }
        }
        let behind = if thrift.is_some() { room as usize } else { 0 };
        let mut raw = Buffer::<u8>::with_size(size + behind);
        raw.resize(size);
        raw.clear_slack();
        let (there, _) = self.read_parts(parts, &mut raw, None, None, &[], u64::MAX)?;
        drop(still);
        let bytes = RawBytes::new(raw.ptr(), size);
        let found = match found {
            Some(x) if there == planned(parts) => x,
            _ => opened::find(bytes, &there, None, room, thrift, &[], &hands)?,
        };
        let mut opened = Opened::default();
        opened.add(found.open(bytes, &there, behind_files(&mut raw, behind), &hands)?);
        let draft =
            Draft { memory: Memory::Own(raw), size, files: planned(parts), there, opened, ..Default::default() };
        Ok(Looked::Opened(Box::new(self.finish(draft, last, None)?)))
    }
    /// Puts what has been opened behind the files of a group, and looks at all of it.
    fn finish(&self, draft: Draft, last: bool, earlier: Option<&mut Earlier>) -> Res<Loaded> {
        let works = self.works;
        let Draft { mut memory, size, mut files, mut there, blank, mut far, mut near, mut prints, opened } = draft;
        let (mut remakes, mut holes, more) = (Vec::new(), Vec::new(), opened.size());
        let several = earlier.is_some();
        if !opened.is_empty() {
            // Contents lie behind all files, so they may copy from these, but not the other way round.
            if let Some(earlier) = earlier {
                for (batch, at) in opened.batches() {
                    let from = size as u64 + at;
                    let pieces = batch.cut(&earlier.knife, from, works.pool, self.priority)?;
                    let streams: Vec<FilePart> =
                        heap::gather(batch.streams.iter().map(|f| FilePart { offset: f.offset + from, ..*f }));
                    let again = earlier.find(&pieces, &streams, works.pool, self.priority)?;
                    far.add_each(again.far);
                    near.add_each(again.near);
                    prints.add_each(batch.prints.iter().map(|p| NewPrint { at: p.at + from, ..*p }));
                }
            }
            let placed = if let (true, Memory::Own(all)) = (opened.is_in_place(), &mut memory) {
                works.status.bytes_opened.fetch_add(opened.size(), Ordering::Relaxed);
                all.resize(size + more as usize); // there is room for that
                all.clear_slack();
                opened.place(size as u64, &mut all[size..], works.pool, self.priority)?
            } else {
                let (all, placed) = self.put_together(RawBytes::new(memory.ptr(), size), opened)?;
                memory = Memory::Own(all);
                placed
            };
            files.add_each(placed.files.iter().copied());
            there.add_each(placed.files);
            (remakes, holes) = (placed.remakes, placed.holes);
        }
        // What is made again nobody can copy. What comes from other groups can be copied from these, piece by piece.
        let within = |all: &[Repeat], p: &NewPrint| {
            let first = all.partition_point(|c| c.end() <= p.at);
            all[first..].iter().take_while(|c| c.to < p.at + u64::from(p.size)).count()
        };
        prints.retain(|p| within(&holes, p) == 0 && 2 * within(&far, p) < MOST_PARTS);
        let scattered = heap::gather(prints.iter().filter(|p| within(&far, p) != 0).copied());
        prints.retain(|p| within(&far, p) == 0);
        let whole = size + more as usize;
        let repeats = if several { RepeatFinder::with(whole, near) } else { RepeatFinder::new(whole) };
        let survey = self.look(RawBytes::new(memory.ptr(), whole), &files, &blank, (!several).then_some(&repeats))?;
        Ok(Loaded {
            size: size as u64,
            opened: more,
            remakes,
            holes,
            last,
            memory,
            parts: there,
            repeats: Some(repeats),
            far,
            prints: [prints, scattered],
            ..self.nothing(survey)
        })
    }
    /// If a part goes on in the middle of a stream: that, with its bytes up to there.
    fn go_on(
        &self, p: &PartRef, there: &[FilePart], unfinished: Option<&(usize, u64, Unfinished)>,
    ) -> Option<(Unfinished, Vec<u8>)> {
        let (_, _, x) = unfinished.filter(|x| (x.0, x.1) == (p.source, p.file_offset))?;
        // what could not be read is not there
        there.first().filter(|f| f.offset == p.offset && f.size == p.size)?;
        let mut lead = heap::filled(0u8, (p.file_offset - x.at) as usize);
        let file = self.source(p).found.open().ok()?;
        file.read_at(x.at, &mut lead).is_ok_and(|n| n == lead.len()).then(|| (x.clone(), lead))
    }
    /// If the last part ends in the middle of a stream: that, for the group with the next one.
    fn goes_on(&self, parts: &[PartRef], unfinished: Option<Unfinished>) -> Option<(usize, u64, Unfinished)> {
        let (p, x) = (parts.last()?, unfinished?);
        let until = p.file_offset + p.size;
        // the stream may have been followed only as far as there was room
        (until < self.source(p).found.size && until - x.at <= MOST_BEFORE).then_some((p.source, until, x))
    }
    /// Parts that have been read come once more, in another group.
    fn put_back(&self, parts: &[PartRef]) {
        for p in parts {
            let s = self.source(p);
            if s.read.swap(p.file_offset, Ordering::Relaxed) != p.file_offset && p.file_offset + p.size == s.found.size
            {
                self.works.status.files_done.fetch_sub(1, Ordering::Relaxed);
            }
        }
    }
    /// How much of what is packed in files has been there before, in this archive or in an earlier version.
    fn see_contents(&self, batch: &mut Batch, earlier: &mut Earlier) -> Res<u64> {
        let (pool, priority) = (self.works.pool, self.priority);
        let pieces = batch.cut(&earlier.knife, 0, pool, priority)?;
        if let Some(older) = self.works.older {
            let found = older.compare_contents(batch.contents(), &batch.streams, &pieces, self.comparing())?;
            earlier.learn(&found.known, pool, priority)?;
            batch.prints = found.new;
        }
        earlier.count_known(&pieces, pool, priority)
    }
    /// The next group for the thorough way, if there are several: as much again as earlier groups have already comes on top. What is
    /// packed in files is opened as they come.
    fn fill_up(&self, cutter: &mut Cutter, earlier: &mut Earlier) -> Res<Loaded> {
        let works = self.works;
        let (pool, priority) = (works.pool, self.priority);
        let most = GROUP_SIZES.thorough.load(Ordering::Relaxed);
        let largest = GROUP_SIZES.with_copies.load(Ordering::Relaxed);
        // with contents it can be a little more, of what is coded and of all together
        let (most_coded, most_of_all) = (most_coded(), most_together());
        let check = || works.check();
        let hands = self.hands(&check);
        // a group may go on to the end of a leaf
        let room = (largest + LEAF).min(self.left);
        let own = || Memory::Own(if self.again { Buffer::with_zeros } else { Buffer::with_size }(room as usize));
        // behind that nobody has written anything, and there are still zeros if it began with them
        let (mut blank, mut touched) = (Vec::new(), if self.again { 0 } else { u64::MAX });
        let mut memory = match self.big_file(cutter, room) {
            Some((file, view)) => Memory::There(view, Some(file)),
            None => own(),
        };
        let (mut files, mut there, mut far, mut near) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut fill, mut copied) = (0, 0);
        let mut prints = Vec::new();
        let (mut opened, mut known) = (Opened::default(), 0);
        let (mut shorter, mut is_limited) = (u64::MAX, false);
        let mut unfinished = lock(&works.unfinished).take();
        loop {
            // what is to be coded so far
            let coded = |fill: u64, opened: &Opened| fill + opened.size() - opened.left_out() - copied - known;
            let before = *cutter;
            let goal = (fill + most.saturating_sub(coded(fill, &opened))).min(largest.saturating_sub(opened.size()));
            // What has been packed is only worth its time if it is the best of all. An ordinary archive looks at everything at once if it fits into
            // a group, and so does a snapshot, which always comes here.
            let step = if works.older.is_some() && fill == 0 { most } else { most / 3 };
            let parts = cutter.take(fill, goal.min(shorter), step);
            if parts.is_empty() {
                break;
            }
            let mut unread = self.unread(&parts)?;
            let seen = match &mut memory {
                Memory::Own(raw) => {
                    let read = || self.read_parts(&parts, raw, None, Some(&earlier.knife), &unread, touched);
                    let seen = works.status.read_time.of(read);
                    touched = touched.max(size_of_parts(&parts) as u64);
                    seen
                }
                Memory::There(view, _) => match self.see_part(view.data(), &parts, &earlier.knife) {
                    // Whoever reads it finds out what is wrong. If there is something already, that is for the next group.
                    Err(Fault::DiskFailed) => {
                        *cutter = before;
                        if fill != 0 {
                            break;
                        }
                        memory = own();
                        touched = if self.again { 0 } else { u64::MAX };
                        continue;
                    }
                    other => other,
                },
            };
            let (mut good, mut pieces) = seen?;
            // nobody takes anything for a file that ends early after all
            unread.retain(|c| good.iter().any(|f| f.offset <= c.to && c.end() <= f.offset + f.size));
            let end = size_of_parts(&parts) as u64;
            let raw = RawBytes::new(memory.ptr(), end as usize);
            let mut expected = planned(&parts);
            let mut gone = 0;
            if works.older.is_some() {
                gone = self.leave_out_known(raw, &parts, &unread, [&mut good, &mut expected], &mut pieces)?;
            }
            let Compared { mut copies, new, .. } = self.compare(raw, &parts, &good, &unread, &pieces, earlier)?;
            copies.sort_unstable_by_key(|c| c.to);
            let most_here = if is_limited { most_coded } else { most_of_all };
            let left = most_here.saturating_sub(end + opened.size());
            let lead = self.go_on(&parts[0], &good, unfinished.as_ref());
            // a snapshot looks into the same files as an ordinary archive would
            let opens = opens_files(works.options.level)
                && unread.is_empty()
                && (works.older.is_none() || parts.iter().any(|p| self.is_worth_opening(p.source)));
            let found = match opens {
                true => opened::find(raw, &good, lead, left, self.thrift(end - fill, fill == 0), &copies, &hands)?,
                false => opened::Found::nothing(),
            };
            // what there is to code if all goes well
            let mut all = coded(end, &opened) + found.content - found.packed() - gone;
            if found.enough && all > most_coded {
                // unless much of it is known
                all -= self.see_contents(&mut found.contents(raw, &good, &hands)?, earlier)?;
            }
            // too much for this group: then it goes to the next one, or a smaller part of it comes here
            if !found.enough || all > most_coded {
                let is_least = end <= LEAF;
                if fill != 0 || !is_least || !is_limited {
                    self.put_back(&parts);
                    *cutter = before;
                }
                if fill != 0 {
                    break;
                }
                if !is_least {
                    // Files are only cut at the end of a leaf, so half of it can be the same once more, but not for ever: a single byte
                    // brings the first leaf alone.
                    shorter = (end.min(shorter) / 2).max(1);
                    continue;
                }
                // A megabyte that has so much content: the rest of it stays closed.
                if !core::mem::replace(&mut is_limited, true) {
                    continue;
                }
            }
            unfinished = self.goes_on(&parts, found.unfinished.clone());
            let mut batch = found.open(raw, &good, None, &hands)?;
            let mut more = 0;
            if !batch.is_empty() {
                more = self.see_contents(&mut batch, earlier)?;
                batch.sort_out(&mut pieces);
                batch.sort_out_copies(&mut copies);
            }
            if !copies.is_empty() {
                let is_copy = |p: &Piece| {
                    let first = copies.partition_point(|c| c.end() <= p.at());
                    copies.get(first).is_some_and(|c| c.to < p.end())
                };
                pieces.iter_mut().for_each(|list| list.retain(|p| !is_copy(p)));
            }
            (shorter, is_limited) = (u64::MAX, false);
            fill = end;
            let mut again = earlier.find(&pieces, &good, pool, priority)?;
            if !copies.is_empty() {
                again.far.add_each(copies);
                again.far.sort_unstable_by_key(|c| c.to);
                keep_in_step(&mut again.far, &good);
                again.far.retain(|c| c.size >= SHORTEST);
            }
            lay_over(&mut again.far, &unread);
            blank.add_each(unread);
            copied += again.far.iter().map(|c| c.size).sum::<u64>() + gone;
            files.add_each(expected);
            there.add_each(good);
            prints.add_each(new);
            far.add_each(again.far);
            near.add_each(again.near);
            known += more;
            opened.add(batch);
            if fill + opened.size() - opened.left_out() - copied - known >= most / 8 * 7 {
                break;
            }
        }
        *lock(&works.unfinished) = unfinished;
        works.is_full.fetch_and(!opened.is_empty(), Ordering::Relaxed);
        let size = fill as usize;
        if let Memory::Own(raw) = &mut memory {
            raw.resize(size);
            raw.clear_slack();
        }
        let draft = Draft { memory, size, files, there, blank, far, near, prints, opened };
        self.finish(draft, cutter.is_done(), Some(earlier))
    }
    /// Files that an earlier version has as they are do not go into the group: they become holes in it that nobody asks for. Returns how
    /// many bytes they have. These stay in memory, but `encode_group()` lets nobody copy from there.
    fn leave_out_known(
        &self, raw: RawBytes, parts: &[PartRef], unread: &[Repeat], files: [&mut Vec<FilePart>; 2],
        pieces: &mut [Vec<Piece>],
    ) -> Res<u64> {
        let older = self.works.older.unwrap();
        // they may have come once before, for a group that was too full
        for p in parts {
            if let Some(start) = self.source(p).whole.swap(0, Ordering::Relaxed).checked_sub(1) {
                older.let_go(start);
            }
        }
        let new = self.new_parts(parts, files[0], unread);
        let found = older.find_whole(raw, &new, self.comparing())?;
        let mut gone: Vec<(u64, u64)> = Vec::new();
        for (p, start) in new.iter().zip(found) {
            if let Some(start) = start {
                let part = &parts[parts.partition_point(|x| x.offset < p.at.offset)];
                self.source(part).whole.store(start + 1, Ordering::Relaxed);
                gone.add((p.at.offset, p.at.offset + p.at.size));
                self.works.status.bytes_done.fetch_add(p.at.size, Ordering::Relaxed);
            }
        }
        let is_gone = |at: u64| gone.get(gone.partition_point(|x| x.1 <= at)).is_some_and(|x| x.0 <= at);
        files.into_iter().for_each(|list| list.retain(|f| !is_gone(f.offset)));
        pieces.iter_mut().for_each(|list| list.retain(|p| !is_gone(p.at())));
        Ok(gone.iter().map(|x| x.1 - x.0).sum())
    }
    fn comparing(&self) -> Comparing<'_> {
        Comparing { pool: self.works.pool, stop: self.works.stop, priority: self.priority }
    }
    /// What nobody has to read of these files, see `Older::unread`.
    fn unread(&self, parts: &[PartRef]) -> Res<Vec<Repeat>> {
        let mut all = Vec::new();
        let Some(older) = self.works.older else { return Ok(all) };
        for p in parts.iter().filter(|p| p.size >= LEAF) {
            let found = &self.source(p).found;
            let (Some(made), Some(before)) = (&found.made, found.older) else { continue };
            let at = FilePart { offset: p.offset, size: p.size, file_offset: p.file_offset };
            let ask = |leaf| made.as_before(leaf).map(|x| x.0);
            all.add_each(older.unread(&at, self.held, before, ask, self.comparing())?);
        }
        Ok(all)
    }
    fn new_parts(&self, parts: &[PartRef], good: &[FilePart], unread: &[Repeat]) -> Vec<NewPart> {
        heap::gather(good.iter().filter(|f| f.size != 0).map(|f| {
            let s = self.source(&parts[parts.partition_point(|p| p.offset < f.offset)]);
            let ends = f.file_offset + f.size == s.found.size;
            let whole = (f.size == s.found.size).then(|| {
                let leaves: Vec<u64> = heap::gather(s.leaves.iter().map(|x| x.load(Ordering::Relaxed)));
                (f.size, hash_combine(&leaves, f.size))
            });
            let mine = unread.iter().filter(|c| f.offset <= c.to && c.end() <= f.offset + f.size);
            NewPart {
                at: *f,
                unread: heap::gather(mine.copied()),
                step: if s.found.made.is_some() { LEAF } else { STEP },
                older: s.found.older,
                places: s
                    .found
                    .made
                    .as_ref()
                    .filter(|_| s.found.older.is_some())
                    .and_then(|made| places_in(&**made, f)),
                whole,
                ends,
            }
        }))
    }
    /// If the archive keeps versions: what it has of these files already.
    fn compare(
        &self, raw: RawBytes, parts: &[PartRef], good: &[FilePart], unread: &[Repeat], pieces: &[Vec<Piece>],
        earlier: &mut Earlier,
    ) -> Res<Compared> {
        let Some(older) = self.works.older else { return Ok(Compared::default()) };
        let (new, hands) = (self.new_parts(parts, good, unread), self.comparing());
        let found = older.compare(raw, self.held, &new, pieces, &earlier.knife, hands)?;
        earlier.learn(&found.known, hands.pool, hands.priority)?;
        Ok(found)
    }
    /// The next `room` bytes where they lie, if they all belong to one file.
    fn big_file(&self, cutter: &Cutter, room: u64) -> Option<(File, View)> {
        let source = *cutter.order.first()?;
        let size = room.min(self.sources[source].found.size - cutter.at);
        if size < room || size < GROUP_SIZES.worth_mapping.load(Ordering::Relaxed) {
            return None;
        }
        self.stay(source, cutter.at, size)
    }
    /// The same as `read_parts()` for a part of a mapped file. `raw`: where the group begins.
    fn see_part(&self, raw: *const u8, parts: &[PartRef], knife: &Knife) -> Res<(Vec<FilePart>, Vec<Vec<Piece>>)> {
        let [p] = parts else { unreachable!("a file has one part in a group, and there is only one") };
        let s = self.source(p);
        let slices: Vec<(u64, usize)> = heap::gather(slices_of(p));
        let raw = RawBytes::new(raw, (p.offset + p.size) as usize);
        let mut pieces: Vec<Vec<Piece>> = heap::gather(slices.iter().map(|_| Vec::new()));
        self.readers().each_of(&mut pieces, self.priority, |k, pieces| {
            self.works.check()?;
            let _span = trace::span("read");
            let (at, size) = slices[k];
            let bytes = unsafe { raw.part((p.offset + at) as usize, size) };
            io::load_soon(bytes.as_ptr(), size);
            let first = ((p.file_offset + at) / LEAF) as usize;
            for (leaf, to) in bytes.chunks(HASH_LEAF).zip(&s.leaves[first..]) {
                to.store(hash_leaf(leaf, 0), Ordering::Relaxed);
            }
            knife.cut(bytes, p.offset + at, pieces);
            Ok(())
        })?;
        s.is_complete(p.file_offset)?;
        s.read.fetch_add(p.size, Ordering::Relaxed);
        self.files_done(p);
        Ok((planned(parts), pieces))
    }

    /// Reads the files of some parts to where they belong in the group. Returns what is really there, and in pieces if
    /// there is a knife. Of what is `unread` only the checksums are asked for, and there are zeros in its place. `touched`: behind that there are zeros already.
    fn read_parts(
        &self, parts: &[PartRef], raw: &mut [u8], filling: Option<&Filling>, knife: Option<&Knife>, unread: &[Repeat],
        touched: u64,
    ) -> Res<(Vec<FilePart>, Vec<Vec<Piece>>)> {
        const { assert!(Knife::STEP == SLICE) };
        let works = self.works;
        let arrived = |bytes: &[u8], offset: u64| {
            if let Some(filling) = filling {
                filling.arrived(bytes, offset);
            }
        };

        /// Slices of big files, handfuls of small ones.
        enum Task {
            Slice { part: usize, at: u64, size: usize },
            Unread { part: usize, at: u64, size: usize },
            Files(core::ops::Range<usize>),
        }
        let mut tasks = Vec::new();
        // The smaller they are, the sooner all threads come to an end together. But the knife begins anew with every slice.
        let step = if knife.is_some() { SLICE } else { HASH_LEAF };
        let in_slices =
            |p: &PartRef| p.size > SLICE as u64 || unread.iter().any(|c| p.offset <= c.to && c.to < p.offset + p.size);
        let mut i = 0;
        while i < parts.len() {
            if in_slices(&parts[i]) {
                let p = &parts[i];
                let mut left = p.offset;
                for (from, to) in beside(unread, p.offset, p.offset + p.size)
                    .into_iter()
                    .chain([(p.offset + p.size, p.offset + p.size)])
                {
                    let skipped = slices(p.file_offset + left - p.offset, from - left, SLICE);
                    let skipped = skipped.map(|(at, size)| (left - p.offset + at, size));
                    tasks.add_each(skipped.map(|(at, size)| Task::Unread { part: i, at, size }));
                    let slices = slices(p.file_offset + from - p.offset, to - from, step);
                    tasks.add_each(slices.map(|(at, size)| Task::Slice { part: i, at: from - p.offset + at, size }));
                    left = to;
                }
                i += 1;
                continue;
            }
            let (first, mut bytes) = (i, 0);
            while i < parts.len() && !in_slices(&parts[i]) && i - first < 32 && bytes < SLICE as u64 / 2 {
                bytes += parts[i].size;
                i += 1;
            }
            tasks.add(Task::Files(first..i));
        }
        let grown = |f: &File, p: &PartRef| {
            let s = self.source(p);
            if !self.check_sizes || p.file_offset != 0 {
                return false;
            }
            match f.size() {
                Ok(now) if now > s.found.size => {
                    s.larger.store(now, Ordering::Relaxed);
                    s.failed.store(true, Ordering::Release);
                    true
                }
                _ => false,
            }
        };
        // The file of a part, unless it has to be left out.
        let open = |p: &PartRef| match self.source(p).found.open() {
            Ok(f) => (!grown(&f, p)).then_some(f),
            Err(e) => {
                works.fail(self.source(p), p.source, e);
                None
            }
        };
        let big: Vec<Option<File>> = heap::gather(parts.iter().map(|p| if in_slices(p) { open(p) } else { None }));
        // where reading a part first came to the end of the file
        let ends: Vec<AtomicU64> = heap::gather(parts.iter().map(|p| AtomicU64::new(p.size)));
        let bytes = Apart::new(raw);
        let read = |f: Option<&File>, i: usize, at: u64, n: usize, together: bool, pieces: &mut Vec<Piece>| {
            let (p, s) = (&parts[i], self.source(&parts[i]));
            let place = p.offset + at;
            // every byte belongs to one task
            let to = unsafe { bytes.part(place as usize, n) };
            let Some(f) = f else {
                to.fill(0);
                return arrived(to, place);
            };
            // hash and search leaf by leaf, while it is in the cache
            let r = f.read_steps(p.file_offset + at, to, together, HASH_LEAF, |leaf, k| {
                let number = ((p.file_offset + at) as usize + k) / HASH_LEAF;
                s.leaves[number].store(hash_leaf(leaf, 0), Ordering::Relaxed);
                arrived(leaf, place + k as u64);
            });
            let got = match r {
                Ok(got) => got,
                Err(e) => {
                    works.fail(s, p.source, e);
                    0
                }
            };
            if got < n {
                ends[i].fetch_min(at + got as u64, Ordering::AcqRel);
                let rest = unsafe { bytes.part(place as usize + got, n - got) };
                rest.fill(0);
                arrived(rest, place + got as u64);
            }
            if let Some(knife) = knife {
                for (skip, n) in slices(p.file_offset + at, got as u64, SLICE) {
                    knife.cut(unsafe { bytes.part((place + skip) as usize, n) }, place + skip, pieces);
                }
            }
        };
        let mut pieces: Vec<Vec<Piece>> = heap::list(tasks.len());
        pieces.resize_with(tasks.len(), Vec::new);
        self.readers().each_of(&mut pieces, self.priority, |t, pieces| {
            works.check()?;
            let _span = trace::span("read");
            match &tasks[t] {
                Task::Slice { part, at, size } => read(big[*part].as_ref(), *part, *at, *size, true, pieces),
                Task::Unread { part, at, size } => {
                    let (p, s) = (&parts[*part], self.source(&parts[*part]));
                    if p.offset + at < touched {
                        unsafe { bytes.part((p.offset + at) as usize, *size) }.fill(0);
                    }
                    let first = ((p.file_offset + at) / LEAF) as usize;
                    for (i, to) in s.leaves[first..first + size / HASH_LEAF].iter().enumerate() {
                        let known = s.found.made.as_ref().and_then(|made| made.as_before((first + i) as u64));
                        to.store(known.expect("it was there a moment ago").1, Ordering::Relaxed);
                    }
                }
                Task::Files(all) => {
                    if t % 8 == 0 {
                        works.status.current(&self.source(&parts[all.start]).found.name);
                    }
                    for i in all.clone() {
                        read(open(&parts[i]).as_ref(), i, 0, parts[i].size as usize, false, pieces);
                    }
                }
            }
            Ok(())
        })?;
        drop(big);
        // Nothing counts behind the first end of a file, even if it grew again meanwhile, and nothing at all of one that failed.
        // What was read there makes way for zeros, which is what others get who find a repeat in there.
        let mut there = Vec::new();
        for (p, end) in parts.iter().zip(&ends) {
            let s = self.source(p);
            s.is_complete(p.file_offset)?;
            let failed = s.failed();
            let good =
                if failed || s.read.load(Ordering::Relaxed) != p.file_offset { 0 } else { end.load(Ordering::Acquire) };
            if good < p.size {
                s.shorter.store(true, Ordering::Relaxed);
                raw[(p.offset + good) as usize..(p.offset + p.size) as usize].fill(0);
                let gone = p.offset + good..p.offset + p.size;
                pieces.iter_mut().for_each(|list| list.retain(|x| x.end() <= gone.start || x.end() > gone.end));
            }
            if failed {
                continue;
            }
            s.read.fetch_add(good, Ordering::Relaxed);
            there.add(FilePart { offset: p.offset, size: good, file_offset: p.file_offset });
            self.files_done(p);
        }
        Ok((there, pieces))
    }
}
/// Where the version before has what was in the place of this part of a file, if that is known of all of it.
fn places_in(made: &dyn MadeUp, f: &FilePart) -> Option<Vec<(u64, u64)>> {
    let mut all: Vec<(u64, u64)> = Vec::new();
    for leaf in f.file_offset / LEAF..(f.file_offset + f.size).div_ceil(LEAF) {
        let Some(then) = made.in_place_of(leaf)? else { continue };
        match all.last_mut() {
            Some(x) if x.1 == then * LEAF => x.1 += LEAF,
            _ => all.add((then * LEAF, (then + 1) * LEAF)),
        }
    }
    Some(all)
}
/// Puts these copies over the others, which make way. Nothing may take a single byte from them: there is nothing in memory that could be stored instead. Both are sorted.
fn lay_over(far: &mut Vec<Repeat>, unread: &[Repeat]) {
    if unread.is_empty() {
        return;
    }
    let mut all = Vec::new();
    for c in far.iter() {
        for (from, to) in beside(unread, c.to, c.end()).into_iter().filter(|x| x.1 - x.0 >= SHORTEST) {
            all.add(Repeat { to: from, from: c.from + (from - c.to) as i64, size: to - from });
        }
    }
    all.add_each(unread.iter().copied());
    all.sort_unstable_by_key(|c| c.to);
    *far = all;
}
/// Cuts a part of a big file, always at the same places in the file, wherever the group begins. Position and size.
fn slices_of(p: &PartRef) -> impl Iterator<Item = (u64, usize)> + use<> {
    slices(p.file_offset, p.size, SLICE)
}
fn slices(first: u64, size: u64, step: usize) -> impl Iterator<Item = (u64, usize)> {
    let mut at = 0;
    core::iter::from_fn(move || {
        let n = (step as u64 - (first + at) % step as u64).min(size - at);
        at += n;
        (n != 0).then_some((at - n, n as usize))
    })
}
/// What is left of the memory of a group behind its files, if it has been made larger for contents.
fn behind_files(raw: &mut Buffer<u8>, size: usize) -> Option<&mut [u8]> {
    debug_assert!(raw.len() + size <= raw.capacity());
    (size != 0).then(|| unsafe { core::slice::from_raw_parts_mut(raw.mut_ptr().add(raw.len()), size) })
}
/// Of a group that ends with these.
fn size_of_parts(parts: &[PartRef]) -> usize {
    parts.last().map_or(0, |p| (p.offset + p.size) as usize)
}
fn planned(parts: &[PartRef]) -> Vec<FilePart> {
    heap::gather(parts.iter().map(|p| FilePart { offset: p.offset, size: p.size, file_offset: p.file_offset }))
}

/// Tells which stretches of a group are complete while it is read: whoever brings the last bytes of one looks at it and
/// searches it for repeats while they are still in the cache.
struct Filling<'a> {
    base: *const u8,
    /// Of every stretch; empty if nobody wants to look.
    missing: Vec<AtomicU64>,
    survey: &'a Survey,
    repeats: Option<&'a RepeatFinder>,
}
unsafe impl Sync for Filling<'_> {}
impl Filling<'_> {
    /// `bytes` belong to `offset` and lie there already.
    fn arrived(&self, bytes: &[u8], mut offset: u64) {
        let end = offset + bytes.len() as u64;
        while offset < end && !self.missing.is_empty() {
            let i = (offset / LEAF) as usize;
            let here = end.min((i as u64 + 1) * LEAF) - offset;
            if self.missing[i].fetch_sub(here, Ordering::AcqRel) == here {
                // all of its bytes are there
                unsafe {
                    {
                        let _span = trace::span("look");
                        self.survey.look(self.base, i);
                    }
                    if let Some(repeats) = self.repeats {
                        repeats.sample_all(self.base, i);
                    }
                }
            }
            offset += here;
        }
    }
}

impl Works<'_> {
    fn check(&self) -> Res {
        if self.stop.stopped() { Err(Fault::Cancelled) } else { self.pool.check() }
    }
    /// If that fails there will be no archive, and other tasks need not go on to their ends.
    fn put(&self, at: u64, data: &[u8]) -> Res {
        self.status.write_time.of(|| self.out.put_early(at, data)).inspect_err(|why| self.pool.give_up(why))
    }
    /// About how much content there is in files that are packed, judging by their names and by what they say about themselves.
    fn packed_contents(&self, sources: &[Source]) -> Res<u64> {
        let packed: Vec<(&Source, Packed)> =
            heap::gather(sources.iter().filter_map(|s| Packed::by_name(&s.found.name).map(|kind| (s, kind))));
        let all = AtomicU64::new(0);
        self.pool.each(packed.len(), Priority::Normal, |i| {
            let (s, kind) = packed[i];
            let size = s.found.size;
            let mut content = size.saturating_mul(if matches!(kind, Packed::Gif) { 24 } else { 4 });
            if size > 1 << 20
                && let Ok(file) = s.found.open()
            {
                let mut end = [0; 4];
                match kind {
                    Packed::Zip => content = content_of_zip(&file).unwrap_or(content),
                    Packed::Gzip if file.read_at(size - 4, &mut end).is_ok_and(|n| n == 4) => {
                        content = content.max(u32::from_le_bytes(end).into());
                    }
                    _ => {}
                }
            }
            all.fetch_add(content.min(size.saturating_mul(1100)), Ordering::Relaxed);
            Ok(())
        })?;
        Ok(all.into_inner())
    }
    /// Leaves a file out that could not be read.
    fn fail(&self, source: &Source, number: usize, e: Error) {
        let mut errors = lock(&self.errors);
        if !source.failed.swap(true, Ordering::AcqRel) {
            errors.insert(number, e);
        }
    }

    /// `how`: `small`, `thorough` and `much` of the group.
    fn encode(&self, f: &Flight, loaded: Loaded, sources: &[Source], how: [bool; 3]) -> Res<Group> {
        let [small, thorough, much] = how;
        let Loaded { size, opened, remakes, holes, memory, parts, survey, repeats, far, words, unread, .. } = loaded;
        let scratch = matches!(memory, Memory::Own(_));
        let hard = much && survey.random() * 100 >= (size + opened) * PATIENCE.random.load(Ordering::Relaxed);
        let (thorough, much) = (thorough && !hard, much && !hard);
        let (bytes, owner, mut view) = match memory {
            Memory::Own(raw) => (RawBytes::new(raw.ptr(), raw.len()), f.owner(raw, true), None),
            Memory::There(there, still) => {
                // the view may go on beyond the group
                let bytes = RawBytes::new(there.data(), size as usize);
                match unread {
                    // the view goes earlier than the rest: whoever needs a piece reads it from the file
                    Some(_) => (bytes, f.owner((), true), Some(f.owner(there, false))),
                    None => (bytes, f.owner((there, still), true), None),
                }
            }
        };
        let read = unread.as_ref().map(|unread| {
            let begin = parts[0].file_offset;
            move |at: u64, to: &mut [u8]| {
                let got = unread.file.read(begin + at, to, true);
                let have = *got.as_ref().unwrap_or(&0);
                if have < to.len() {
                    let e = got.err().unwrap_or_else(|| Error {
                        os_code: io::END_OF_FILE,
                        path: PathBuf::new(),
                        ..Default::default()
                    });
                    // other groups may already rely on what was there a moment ago
                    if !f.alone {
                        lock(&self.lost).get_or_insert_with(|| Error {
                            path: sources[unread.source].found.source.clone(),
                            ..e.clone()
                        });
                    }
                    self.fail(&sources[unread.source], unread.source, e);
                    to[have..].fill(0);
                }
            }
        });
        let raw = RawGroup {
            bytes,
            scratch,
            owner: Some(owner),
            read: read.as_ref().map(|read| read as _),
            view: view.take(),
            leaves: match &unread {
                Some(x) => &sources[x.source].leaves[x.first_leaf..][..bytes.len().div_ceil(HASH_LEAF)],
                None => &[],
            },
            words: &words,
            space: &self.space,
            opened,
            remakes,
            holes: &holes,
            last: f.last,
            alone: f.alone,
            small,
            thorough,
            much,
            nearly_done: &|| f.nearly_done.give(),
        };
        let job = Job { pool: self.pool, stop: self.stop, bytes_done: &self.status.bytes_done };
        let sink = |block: usize, at: u64, payload: &[u8]| self.write_block(f, block, at, payload);
        let group = encode_group(raw, &parts, &survey, repeats.as_ref(), &far, self.options.level, job, &sink)?;
        lock(&self.lost).take().map_or(Ok(group), |e| Err(e.into()))
    }
    fn write_block(&self, f: &Flight, block: usize, mut at: u64, payload: &[u8]) -> Res {
        let _span = trace::span("write");
        let mut sealed = None;
        if let Some(cipher) = &self.cipher {
            let mut out = Buffer::<u8>::with_size(payload.len() + Cipher::OVERHEAD);
            cipher.seal(payload, &block_context(Vintage::Latest, f.start, block), &mut out)?;
            sealed = Some(out);
            at += (block * Cipher::OVERHEAD) as u64;
        }
        {
            let mut landing = lock(&f.landing);
            match landing.at {
                Some(begin) => at += begin,
                None => {
                    landing.waiting.add((at, sealed.unwrap_or_else(|| Buffer::copy_of(payload))));
                    return Ok(());
                }
            }
        }
        self.put(at, sealed.as_deref().unwrap_or(payload))
    }
    /// From here on the blocks of a group go to their places.
    fn place(&self, f: &Flight, begin: u64) -> Res {
        let mut waiting = {
            let mut landing = lock(&f.landing);
            landing.at = Some(begin);
            core::mem::take(&mut landing.waiting)
        };
        // These can be most blocks of the group, and the next one only starts when they are written.
        self.pool.each_of(&mut waiting, Priority::Urgent, |_, (at, data)| {
            let _span = trace::span("write");
            self.put(begin + *at, data)?;
            data.release();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use core::cell::Cell;
    use std::fs;

    use super::*;

    thread_local!(static WRONG: Cell<bool> = const { Cell::new(false) });
    /// An index that is as wrong as somebody here wants it to be.
    pub fn perhaps_wrong(mut index: Index) -> Index {
        if WRONG.get() {
            index.groups[0].raw_size += 1;
        }
        index
    }

    /// However groups divide large files, all of them get there, in order and without gaps. In archives with versions they go on at a multiple of `STEP`, whatever comes before them and however much room there is.
    #[test]
    fn where_groups_divide_files() {
        const M: u64 = 1 << 20;
        let sizes = [300_000, 25 * M + 7, 5, 8 * M, 4 * M + 1, 90 * M, 1, 3 * M];
        let source = |size: &u64| Source { found: Found { size: *size, ..Default::default() }, ..Default::default() };
        let (sources, order): (Vec<Source>, Vec<usize>) =
            (sizes.iter().map(source).collect(), (0..sizes.len()).collect());
        for (most, keeps_versions) in [1, 2, 3 * M, 10 * M, 16 * M, 33 * M + 5, 1 << 40]
            .into_iter()
            .flat_map(|most| [(most, false), (most, true)])
        {
            let mut cutter = Cutter { sources: &sources, order: &order, at: 0, keeps_versions };
            let mut there = vec![0; sizes.len()];
            while !cutter.is_done() {
                let (mut fill, mut count) = (0, 0);
                // a group is filled in several steps
                loop {
                    let parts = cutter.take(fill, most, u64::MAX);
                    if parts.is_empty() {
                        break;
                    }
                    for p in parts {
                        assert_eq!((p.offset, p.file_offset), (fill, there[p.source]), "groups of {most}");
                        (fill, there[p.source], count) = (fill + p.size, there[p.source] + p.size, count + 1);
                        let is_whole = there[p.source] == sizes[p.source];
                        assert!(p.size != 0 && (is_whole || there[p.source] % M == 0), "groups of {most}");
                        let is_even = is_whole || there[p.source] % STEP == 0;
                        assert!(is_even || !keeps_versions || most < STEP, "groups of {most}: {}", there[p.source]);
                    }
                }
                assert!(count != 0 && fill < most + M, "a group of {fill} bytes, and {most} would be enough");
            }
            assert_eq!(there, sizes, "groups of {most}");
        }
    }

    /// What nobody can open again is no success, and does not cost the archive that was there.
    #[test]
    fn what_cannot_be_opened_is_not_kept() {
        let folder = std::env::temp_dir().join(format!("furl-not-kept-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let (letter, archive) = (folder.join("letter.txt"), folder.join("a.furl"));
        fs::write(&letter, "Dear all, ".repeat(500)).unwrap();
        let input = |name: &str| vec![Input { source: letter.clone(), archive_path: name.into() }];
        let names = || {
            let mut all: Vec<_> = fs::read_dir(&folder).unwrap().map(|e| e.unwrap().file_name()).collect();
            all.sort();
            all
        };
        for password in ["", "secret"] {
            let options = CreateOptions { password: password.into(), ..Default::default() };
            let make = |to: &Path| create(to, &input("one"), &options, NO_PROGRESS, &StopToken::new());
            let add = || {
                let u = UpdateRequest { add: input("two"), ..Default::default() };
                update(&archive, &u, &options, NO_PROGRESS, &StopToken::new())
            };
            make(&archive).unwrap();
            let before = fs::read(&archive).unwrap();
            WRONG.set(true);
            for e in [make(&folder.join("b.furl")).unwrap_err(), add().unwrap_err()] {
                assert!(e.code == Errc::Io && e.is_internal(), "{e}");
            }
            WRONG.set(false);
            assert!(fs::read(&archive).unwrap() == before, "the old one is not what it was");
            assert_eq!(names(), ["a.furl", "letter.txt"], "something stays behind");
            add().unwrap();
            assert_eq!(open(&archive, password, &StopToken::new()).unwrap().entries().len(), 2);
            fs::remove_file(&archive).unwrap();
        }
        fs::remove_dir_all(&folder).unwrap();
    }
}
