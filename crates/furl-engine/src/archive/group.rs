//! A group: a stretch of the stream that is held in memory while it is packed or unpacked.
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use super::index::{Remake, Repeat};
use crate::StopToken;
use crate::base::aside::Aside;
use crate::base::bytes::ByteWriter;
use crate::base::heap;
use crate::base::memory::{Arena, Stock};
use crate::base::pool::{Pool, Priority, works_for};
use crate::base::{Buffer, Fault, Res, SLACK};
use crate::codec::text::words::WordCounter;
use crate::codec::{bwt, lz, runs};

/// Where a file lies in the group (or the part of it that does).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct FilePart {
    /// In the group.
    pub offset: u64,
    pub size: u64,
    /// Of its first byte within the file.
    pub file_offset: u64,
}

/// What everybody who works for the caller needs.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub pool: &'a Pool,
    pub stop: &'a StopToken,
    pub bytes_done: &'a dyn Count,
}
impl Job<'_> {
    /// Also tells the codecs that this thread calls afterwards when to stop.
    pub fn check(&self) -> Res {
        works_for(self.stop);
        if self.stop.stopped() { Err(Fault::Cancelled) } else { self.pool.check() }
    }
    pub fn done(&self, bytes: u64) {
        self.bytes_done.add(bytes);
    }
}
/// Where a job says how far it is.
pub trait Count: Sync {
    fn add(&self, bytes: u64);
}
impl Count for AtomicU64 {
    fn add(&self, bytes: u64) {
        self.fetch_add(bytes, Ordering::Relaxed);
    }
}
/// For whoever works on the same bytes several times: one of `of` bytes counts.
pub struct OneOf<'a> {
    to: &'a dyn Count,
    of: u64,
    done: AtomicU64,
}
impl<'a> OneOf<'a> {
    pub const fn new(to: &'a dyn Count, of: u64) -> Self {
        Self { to, of, done: AtomicU64::new(0) }
    }
}
impl Count for OneOf<'_> {
    fn add(&self, bytes: u64) {
        let before = self.done.fetch_add(bytes, Ordering::Relaxed);
        self.to.add((before + bytes) / self.of - before / self.of);
    }
}
#[test]
fn parts_of_what_is_done_add_up() {
    let all = AtomicU64::new(0);
    let parts = [2, 4, 4].map(|of| OneOf::new(&all, of));
    for bytes in [1, 2, 3, 1000, 7] {
        parts.iter().for_each(|part| part.add(bytes));
    }
    assert_eq!(all.into_inner(), 1013 / 2 + 1013 / 4 * 2);
}

/// Receives finished blocks: their number, position within the group's payload and content. Called from many threads, but
/// numbers and positions are given out in order.
pub type BlockSink<'a> = &'a (dyn Fn(usize, u64, &[u8]) -> Res + Sync);

/// Lets go of something when the last one who needs it is done.
pub struct Owner(Option<Box<dyn FnOnce() + Send + Sync>>);
impl Owner {
    pub fn new(let_go: impl FnOnce() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self(Some(Box::new(let_go))))
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if let Some(let_go) = self.0.take() {
            let_go();
        }
    }
}

/// The bytes of a group, readable `SLACK` bytes past their end. They are only there as long as somebody has the `Owner`
/// that belongs to them.
#[derive(Clone, Copy)]
pub struct RawBytes {
    data: *const u8,
    size: usize,
}
unsafe impl Send for RawBytes {}
unsafe impl Sync for RawBytes {}
/// None.
impl Default for RawBytes {
    fn default() -> Self {
        Self::new(core::ptr::dangling(), 0)
    }
}
impl RawBytes {
    pub const fn new(data: *const u8, size: usize) -> Self {
        Self { data, size }
    }
    pub const fn ptr(self) -> *const u8 {
        self.data
    }
    pub const fn len(self) -> usize {
        self.size
    }
    pub const fn is_empty(self) -> bool {
        self.size == 0
    }
    /// # Safety
    /// Whoever calls holds the owner for as long as the result is used, and nobody writes there.
    pub unsafe fn part<'a>(self, at: usize, size: usize) -> &'a [u8] {
        debug_assert!(at <= self.size && size <= self.size - at);
        core::slice::from_raw_parts(self.data.add(at), size)
    }
    pub unsafe fn all<'a>(self) -> &'a [u8] {
        self.part(0, self.size)
    }
    /// Ends the job if a repeat does not have the bytes that it is supposed to repeat: better no archive than one that has lost a file.
    ///
    /// # Safety
    /// As for `part()`.
    pub unsafe fn check(self, c: &Repeat) {
        let [from, to] = [c.from as usize, c.to as usize].map(|at| self.part(at, c.size as usize));
        assert!(from == to, "what stands at {} is no copy of {} bytes at {}", c.to, c.size, c.from);
    }
}

/// Copies bytes of a group, from a position on.
pub type Read<'a> = &'a (dyn Fn(u64, &mut [u8]) + Sync);

pub struct RawGroup<'a> {
    pub bytes: RawBytes,
    /// May serve as working space and be garbage afterwards.
    pub scratch: bool,
    /// Lets go of them; happens as soon as they are not needed any more.
    pub owner: Option<Arc<Owner>>,
    /// For whoever needs a good deal of them and only once: when they lie in a file, that takes less than to look at them
    /// there. None if they are in memory. What cannot be read is zero.
    pub read: Option<Read<'a>>,
    /// Of the file: `bytes` are only valid as long as somebody has this.
    pub view: Option<Arc<Owner>>,
    /// Checksums of the content that are still to be made, if any.
    pub leaves: &'a [AtomicU64],
    /// Of samples, if they have been counted already.
    pub words: &'a [WordCounter],
    /// Working memory that all groups have in common.
    pub space: &'a Stock<Arena>,
    /// How much at the end is not of files but has been opened, and what is made of that.
    pub opened: u64,
    pub remakes: Vec<Remake>,
    /// What is not to be coded for that reason. Sorted by target.
    pub holes: &'a [Repeat],
    /// No other group comes after this one ...
    pub last: bool,
    /// ... nor before.
    pub alone: bool,
    /// Files are so small that to open them takes longer than all else, see `Patience::file`.
    pub small: bool,
    /// How to pack it, see `Patience`.
    pub thorough: bool,
    /// There are many files, and so much in them that time counts in the thorough way as well. Not at the highest level.
    pub much: bool,
    /// Called once, by any thread: there is hardly more left to begin than the threads can do at a time, so the next group
    /// should make its preparations.
    pub nearly_done: &'a (dyn Fn() + Sync),
}

/// The highest level packs everything the thorough way. The standard level does so where it hardly shows in the time.
/// Tests change the limits to see all ways at work.
pub struct Patience {
    /// For text, if there is no more of it than this: not enough for blocks for all threads anyway.
    pub text: AtomicU64,
    /// For everything, if files are no larger than this on average. To open them takes longer than all else then, as a
    /// virus scanner looks at each of them. Most of them are source code and the like, which gains the most.
    pub file: AtomicU64,
    /// For everything, if all files together have no more than this. That usually takes 40 to 70 ms longer, with four threads or many.
    pub few: AtomicU64,
    /// The same for what takes several groups, where the thorough way has to be quicker ...
    pub folder: AtomicU64,
    /// ... but not for a group if so many percent of it look as if they were packed already: they take the better search three times as long, for next
    /// to nothing.
    pub random: AtomicU64,
    /// To open what is packed in a big file, if that is no larger. Files that are packed as a whole and many small ones are always opened.
    pub packed: AtomicU64,
    /// How much content may come out of what is opened, in bytes ...
    pub content: AtomicU64,
    /// ... and one more for so many bytes of files.
    pub share: AtomicU64,
    /// A stream with more content for a packed byte than this stays closed.
    pub ratio: AtomicU64,
}
impl Patience {
    /// Whether text gets the thorough way in a group whose rest does not, see `text`. Its steps take long one after the other. So if there is so much
    /// of something else that all threads are busy with it for longer, that would only keep them waiting in the end.
    pub fn has_little_text(&self, text: u64, size: u64) -> bool {
        const MUCH: u64 = 128 << 20;
        text != 0 && text <= self.text.load(Ordering::Relaxed) && (size <= MUCH || text >= size / 4)
    }
}
pub static PATIENCE: Patience = Patience {
    text: AtomicU64::new(64 << 20),
    file: AtomicU64::new(48 << 10),
    few: AtomicU64::new(8 << 20),
    folder: AtomicU64::new(2 << 20),
    random: AtomicU64::new(15),
    packed: AtomicU64::new(64 << 20),
    content: AtomicU64::new(16 << 20),
    share: AtomicU64::new(8),
    ratio: AtomicU64::new(64),
};

/// How large groups get. Tests make them small to see what several have to do with each other.
pub struct GroupSizes {
    pub usual: AtomicU64,
    /// The thorough way needs a multiple of a group in memory. If there have to be several, smaller ones take a third less of
    /// it, are done sooner and get 0.1 % larger. What earlier groups have already takes no such memory and does not count,
    pub thorough: AtomicU64,
    /// but it takes its place in the group itself, which is not to get any larger than this.
    pub with_copies: AtomicU64,
    /// A group that lies in one file is not copied into memory if it has this size.
    pub worth_mapping: AtomicU64,
}
pub static GROUP_SIZES: GroupSizes = GroupSizes {
    usual: AtomicU64::new(256 << 20),
    thorough: AtomicU64::new(192 << 20),
    with_copies: AtomicU64::new(384 << 20),
    worth_mapping: AtomicU64::new(8 << 20),
};
impl GroupSizes {
    pub fn set(&self, usual: u64, thorough: u64, with_copies: u64, worth_mapping: u64) {
        self.usual.store(usual, Ordering::Relaxed);
        self.thorough.store(thorough, Ordering::Relaxed);
        self.with_copies.store(with_copies, Ordering::Relaxed);
        self.worth_mapping.store(worth_mapping, Ordering::Relaxed);
    }
}

/// What the search for repeats has found.
#[derive(Default)]
pub struct Repeats {
    /// Sorted by target. Targets do not overlap, and every source ends before its target begins.
    pub taken: Vec<Repeat>,
    /// Repeats that are left to the lanes, because these make more of them; also sorted by target.
    pub left: Vec<Repeat>,
    /// The same for text, and shorter ones, if somebody wants to know: blocks that know nothing of each other make nothing of them.
    pub between: Vec<Repeat>,
}

/// The index of a large archive can be long. In parts it is packed by many threads, and there is no limit to it. This takes
/// the second version of the format.
pub fn pack_in_parts(data: &[u8], pool: &Pool) -> Res<Vec<u8>> {
    if data.len() <= METADATA_PART {
        return Ok(pack_small(data));
    }
    let mut parts: Vec<(&[u8], Vec<u8>)> = heap::gather(data.chunks(METADATA_PART).map(|x| (x, Vec::new())));
    pool.each_of(&mut parts, Priority::Urgent, |_, (plain, packed)| {
        *packed = pack_small(plain);
        Ok(())
    })?;
    let mut w = ByteWriter::new();
    w.byte(IN_PARTS.into());
    w.number(data.len() as u64);
    parts.iter().for_each(|(_, packed)| w.sized(packed));
    if data.len() > most_in_parts(w.len()) {
        return Ok(plainly(data));
    }
    Ok(w.into_data())
}
/// What so many bytes may become: more than any index that means something, and no more than can be had for them.
pub const fn most_in_parts(packed: usize) -> usize {
    (16 << 20) + packed.saturating_mul(1 << 10)
}
fn plainly(data: &[u8]) -> Vec<u8> {
    let mut plain = heap::list(data.len() + 1);
    plain.push(0);
    plain.extend_from_slice(data);
    plain
}
/// So much of it is in every part but the last one.
pub const METADATA_PART: usize = 1 << 20;
/// Where otherwise the name of a codec stands.
pub const IN_PARTS: u8 = 3;
// Methods of `pack_small()`, apart from 0 for what stays as it is.
pub const SORTED: u8 = 1;
/// LZ as it was up to version 1.5 of Furl, for reading only, and as it is now.
pub const MATCHED_BEFORE: u8 = 2;
pub const MATCHED: u8 = 4;

/// Small metadata is packed with whatever codec suits it best. The first byte of the result names it.
pub fn pack_small(data: &[u8]) -> Vec<u8> {
    let n = data.len();
    if !(16..=bwt::MAX_BLOCK).contains(&n) {
        return plainly(data);
    }
    let mut input = Buffer::copy_of(data);
    input.clear_slack();
    let input = &input;
    // None if that is no shorter
    let finish = |method: u8, start: Option<u32>, coded: &[u8]| {
        let mut w = ByteWriter::new();
        w.byte(method.into());
        w.number(n as u64);
        if let Some(start) = start {
            w.number(start.into());
        }
        w.bytes(coded);
        (!coded.is_empty() && w.len() <= n).then(|| w.into_data())
    };
    let sort = || unsafe {
        let mut out = Buffer::<u8>::with_size(runs::bound(n) + SLACK);
        let mut sorted = Buffer::<u8>::with_size(n + SLACK);
        let mut start = [0];
        bwt::forward(input.ptr(), n, sorted.mut_ptr(), &mut start, &mut bwt::Workspace::default());
        let size = runs::encode(sorted.ptr(), n, out.mut_ptr(), &mut runs::Workspace::default());
        finish(SORTED, Some(start[0]), &out[..size])
    };
    let find_matches = || unsafe {
        if n > lz::MAX_BLOCK {
            return None;
        }
        let mut out = Buffer::<u8>::with_size(lz::bound(n) + SLACK);
        let mut ws = lz::Workspace::default();
        let size = lz::encode(input.ptr(), 0, n, lz::Contents::Other, &[], lz::Effort::Normal, out.mut_ptr(), &mut ws);
        finish(MATCHED, None, &out[..size])
    };
    // the longer it is, the longer somebody waits for it
    let (sorted, matched) = if n < 100_000 {
        (sort(), find_matches())
    } else {
        std::thread::scope(|scope| {
            let aside = Aside::new(scope, || Ok(sort()));
            let matched = find_matches();
            (aside.and_then(Aside::get).unwrap_or_else(|_| sort()), matched)
        })
    };
    let best = sorted.into_iter().chain(matched).min_by_key(Vec::len);
    best.unwrap_or_else(|| plainly(data))
}
