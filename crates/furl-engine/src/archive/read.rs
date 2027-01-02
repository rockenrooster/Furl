//! Furl's own archives: listing and decoding.
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use super::container::{Container, Versions, name_of_program};
use super::contents::{Contents, Kind, Listing, Request, Target, not_good};
use super::decode::{Ends, Ranges, Stretch, decode_group, needed_from_earlier, symbols_for_card};
use super::group::Job;
use super::index::{Group, Item, LANES, LiveMap, Repeat, group_at};
use super::io;
use super::progress::Status;
use super::proven::{Leaf, Proven};
use super::salvage;
use super::same::Content;
use crate::base::agenda::Agenda;
use crate::base::aside::Aside;
use crate::base::hash::{HASH_LEAF, hash_combine, hash_leaf};
use crate::base::heap::{self, Roomy};
use crate::base::memory;
use crate::base::pool::{Pool, Priority, attempt, for_many, list_of, lock};
use crate::base::{Apart, Buffer, Fault, Handed, Res, Sent, trace};
use crate::card::Help;
use crate::*;

const LEAF: u64 = HASH_LEAF as u64;

pub struct Own {
    /// Without the items: these are in the list.
    c: Container,
    /// Nobody has asked for a certain version, so a test is about all of them.
    whole: bool,
}

/// `version`: if it keeps several, and not the latest one is wanted. `versions`: how to read such an archive; without that it is refused.
pub fn open(
    path: &Path, password: &str, version: Option<u32>, versions: Option<&'static Versions>, stop: &StopToken,
) -> Res<Contents<Own>> {
    let mut c = Container::of(io::File::open(path)?, password, version, versions, stop)?;
    let items = core::mem::take(&mut c.index.items);
    let mut info = ArchiveInfo {
        bytes_packed: c.file_size,
        format_version: c.header.version.into(),
        program: name_of_program(c.header.program),
        level: c.index.level,
        encrypted: c.header.encrypted,
        created: c.index.created,
        comment: c.index.comment.clone(),
        ..Default::default()
    };
    if let Some(book) = &c.book {
        info.program = name_of_program(book.ledger.program);
        info.versions = heap::gather(book.versions.iter().map(|v| v.about.clone()));
        let last = info.versions.last().map(|v| v.number);
        info.version = version.or(last).unwrap_or(0);
        info.can_change = info.version == last.unwrap_or(0);
        info.flaw = book.why_lost().unwrap_or_default();
        info.damaged = !info.flaw.is_empty();
    }
    if c.start != 0 {
        info.format = Format::SelfExtracting;
        info.format_name = "Furl, self-extracting".into();
    }
    let names: [&str; LANES] = ["Stored", "Text", "Tables", "Programs", "Pictures and sound"];
    let mut shares = names.map(|name| MethodShare { name: name.into(), bytes_in: 0, bytes_packed: 0 });
    for g in &c.index.groups {
        // what repeats in contents is no news to anybody
        let of_files = |x: &&Repeat| !x.is_hole() && x.to < g.raw_size;
        info.bytes_deduplicated += g.repeats.iter().filter(of_files).map(|x| x.size).sum::<u64>();
        info.bytes_opened += g.remakes.iter().map(|x| x.size).sum::<u64>();
        for b in &g.blocks {
            info.blocks += 1;
            let s = &mut shares[b.lane as usize];
            s.bytes_packed += u64::from(b.size);
            s.bytes_in += b.pieces.iter().map(|p| u64::from(p.size)).sum::<u64>();
        }
    }
    info.methods = shares.into_iter().filter(|s| s.bytes_in != 0).collect();
    let pool = for_many(items.len());
    let mut list = Listing::with(pool.as_ref(), path.to_path_buf(), items, info)?;
    share_out(&mut list, &c.index.groups, pool.as_ref())?;
    Ok(Contents { list, kind: Own { c, whole: version.is_none() } })
}

/// The share of every file in the packed size: by the compression of the data it lies in.
fn share_out(list: &mut Listing, groups: &[Group], pool: Option<&Pool>) -> Res {
    struct Span {
        begin: u64,
        end: u64,
        ratio: f64,
    }
    let mut spans: Vec<Span> = Vec::new();
    for g in groups {
        let live = LiveMap::new(&g.repeats, g.whole());
        // contents belong to those bytes of files that are made of them
        let mut opened = heap::filled(0.0, g.remakes.len());
        for b in &g.blocks {
            let raw: u64 = b.pieces.iter().map(|p| u64::from(p.size)).sum();
            let ratio = f64::from(b.size) / raw.max(1) as f64;
            for p in &b.pieces {
                live.each(p.offset, p.size.into(), |mut at, mut n| {
                    if at < g.raw_size {
                        let here = n.min(g.raw_size - at);
                        // what lies between slices is counted with them
                        let i = g.remakes.partition_point(|x| x.end() <= at);
                        if g.remakes.get(i).is_none_or(|x| x.to >= at + here) {
                            spans.add(Span { begin: g.start + at, end: g.start + at + here, ratio });
                        }
                        (at, n) = (at + here, n - here);
                    }
                    let mut i = g.remakes.partition_point(|x| x.from + x.content <= at);
                    while n != 0
                        && let Some(x) = g.remakes.get(i)
                    {
                        let here = n.min((x.from + x.content).saturating_sub(at));
                        opened[i] += ratio * here as f64;
                        (at, n, i) = (at + here, n - here, i + 1);
                    }
                });
            }
        }
        for (x, packed) in g.remakes.iter().zip(opened) {
            let begin = g.start + x.to;
            let size = x.end() - x.to;
            spans.add(Span { begin, end: begin + size, ratio: packed / size as f64 });
        }
    }
    spans.sort_unstable_by_key(|s| s.begin);
    let mut before = heap::list(spans.len() + 1);
    let mut sum = 0.0;
    before.push(sum);
    for s in &spans {
        sum += s.ratio * (s.end - s.begin) as f64;
        before.push(sum);
    }
    let packed_until = |at: u64| match spans.partition_point(|s| s.begin <= at) {
        0 => 0.0,
        i => before[i - 1] + spans[i - 1].ratio * (at.min(spans[i - 1].end) - spans[i - 1].begin) as f64,
    };
    let packed = list_of(pool, list.order.len(), |i| {
        let f = &list.items[list.order[i] as usize];
        if f.size == 0 { 0 } else { (packed_until(f.start + f.size) - packed_until(f.start) + 0.5) as u64 }
    })?;
    list.entries.iter_mut().zip(packed).for_each(|(e, packed)| e.packed = packed);
    Ok(())
}

/// The part of an item that lies in one group.
#[derive(Clone, Copy)]
struct Part {
    /// In the group.
    offset: u64,
    size: u64,
    item_offset: u64,
    item: u32,
    /// In the table of states.
    state: usize,
}

/// Who still needs the parts of a big file that is being made: one for every leaf that is still to come, and others who
/// look at them. A part that nobody needs can be let go of.
#[derive(Default)]
struct Needed(Vec<AtomicU32>);
impl Needed {
    /// Makes room for the parts up to a position in a file.
    fn grow(&mut self, until: u64, file_size: u64, part_size: u64) {
        while (self.0.len() as u64 * part_size) < until {
            let left = file_size - self.0.len() as u64 * part_size;
            self.0.add(AtomicU32::new(left.min(part_size).div_ceil(LEAF) as u32));
        }
    }
    /// Whether nobody keeps count, because the file has only one part.
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// False if the part has gone already.
    fn hold(&self, part: usize) -> bool {
        let more = |n: u32| if n != 0 { Some(n + 1) } else { None };
        self.0[part].fetch_update(Ordering::AcqRel, Ordering::Relaxed, more).is_ok()
    }
    /// True for the last one.
    fn drop(&self, part: usize) -> bool {
        self.0[part].fetch_sub(1, Ordering::AcqRel) == 1
    }
}

/// An item on its way.
#[derive(Default)]
struct State {
    left: AtomicU64,
    leaves: Vec<AtomicU64>,
    bad: AtomicBool,
    /// Of a file that has several.
    parts: Needed,
}
impl State {
    /// So many more bytes of a file are there. If these were the last ones, it is closed: `first` is called, and then the target hears whether the file is good. `check`: whether there are checksums.
    #[expect(clippy::too_many_arguments)]
    fn arrived(
        &self, n: u64, first: impl FnOnce() -> Res, number: u32, f: &Item, target: &dyn Target, status: &Status,
        check: bool,
    ) -> Res {
        if self.left.fetch_sub(n, Ordering::AcqRel) != n {
            return Ok(());
        }
        let _span = trace::span("finish file");
        let leaves: Vec<u64> = heap::gather(self.leaves.iter().map(|x| x.load(Ordering::Relaxed)));
        let is = if check { hash_combine(&leaves, f.size) } else { f.checksum };
        first()?;
        if is == f.checksum {
            target.close(number, true)?;
            status.files_done.fetch_add(1, Ordering::Relaxed);
        } else {
            target.close_wrong(number, is)?;
            self.bad.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}

/// Touches the pages of a mapped file that is being made, before those come who have something to write. When many threads
/// need new pages of a file at the same time, they spend most of it waiting for each other in the system.
unsafe fn bring_in(at: *mut u8, size: u64, enough: &AtomicBool) {
    let _span = trace::span("bring in");
    for i in (0..size as usize).step_by(4096) {
        if enough.load(Ordering::Relaxed) {
            return;
        }
        // others may be writing there already
        let _ = AtomicU8::from_ptr(at.add(i)).compare_exchange(0, 0, Ordering::Relaxed, Ordering::Relaxed);
    }
}
const MANY_THREADS: usize = 8;

/// Memory for a group, made when somebody needs it.
#[derive(Default)]
struct Room {
    at: OnceLock<(Sent<*mut u8>, bool)>,
    making: Mutex<()>,
    memory: Handed<Buffer<u8>>,
}
impl Room {
    /// Where it is, and whether that is the file itself.
    fn get(&self, size: usize, direct: impl FnOnce() -> Res<Option<*mut u8>>) -> Res<(*mut u8, bool)> {
        if let Some((at, direct)) = self.at.get() {
            return Ok((at.get(), *direct));
        }
        let _making = lock(&self.making);
        if self.at.get().is_none() {
            let place = match direct()? {
                Some(at) => (Sent(at), true),
                None => {
                    // only one thread is here
                    let memory = unsafe { self.memory.get() };
                    memory.resize(size);
                    (Sent(memory.mut_ptr()), false)
                }
            };
            let _ = self.at.set(place);
        }
        let (at, direct) = self.at.get().unwrap();
        Ok((at.get(), *direct))
    }
}

/// Stretches of a group that later ones copy from, set aside until the last of them is done.
pub struct Kept {
    /// Their beginnings among all that groups have, and where they lie in `data`.
    pub places: Vec<(u64, usize)>,
    pub data: Buffer<u8>,
}
impl Kept {
    /// # Safety
    /// These stretches of the group have been restored at `raw`.
    unsafe fn new(g: &Group, which: &Ranges, raw: *const u8, pool: &Pool) -> Res<Self> {
        let _span = trace::span("keep");
        const TASK: usize = 1 << 20;
        let (mut places, mut tasks, mut size) = (Vec::new(), Vec::new(), 0);
        for s in which.iter() {
            places.add((g.held + s.offset, size));
            for skip in (0..s.size as usize).step_by(TASK) {
                tasks.add((s.offset as usize + skip, size + skip, TASK.min(s.size as usize - skip)));
            }
            size += s.size as usize;
        }
        let mut data = Buffer::<u8>::with_size(size);
        let all = Apart::new(&mut data);
        let raw = Sent(raw);
        pool.each(tasks.len(), Priority::Normal, |t| {
            let (from, to, n) = tasks[t];
            unsafe { all.part(to, n).copy_from_slice(core::slice::from_raw_parts(raw.get().add(from), n)) };
            Ok(())
        })?;
        Ok(Self { places, data })
    }
    /// Bytes of one of the stretches. `at`: among all that groups have.
    pub fn bytes(&self, at: u64, size: usize) -> Option<&[u8]> {
        let (begin, place) = self.places[self.places.partition_point(|x| x.0 <= at).checked_sub(1)?];
        let from = place + (at - begin) as usize;
        self.data.get(from..from + size)
    }
    pub fn copy(&self, at: u64, to: &mut [u8]) -> Res {
        to.copy_from_slice(self.bytes(at, to.len()).ok_or(Fault::Damaged)?);
        Ok(())
    }
}

/// How much memory may hold what later groups need. The rest is restored once more for everyone who asks for it.
fn room_to_keep() -> u64 {
    (memory::available() / 4).clamp(256 << 20, 4 << 30).min(KEEP_AT_MOST.load(Ordering::Relaxed))
}
/// Tests change it to see both ways at work.
pub static KEEP_AT_MOST: AtomicU64 = AtomicU64::new(u64::MAX);

/// What groups have to do with each other when some of them copy from others.
struct Lending<'a> {
    groups: &'a [Group],
    /// Of every group, what later ones need, and which one is the last of them.
    needs: Vec<(Ranges, usize)>,
    kept: Vec<Option<Kept>>,
    room: u64,
}
impl<'a> Lending<'a> {
    fn new(groups: &'a [Group]) -> Self {
        let any = groups.iter().any(|g| g.far_copies().next().is_some());
        let count = if any { groups.len() } else { 0 };
        let mut kept = heap::list(count);
        kept.resize_with(count, || None);
        let mut needs = heap::list(count);
        needs.resize_with(count, Default::default);
        Self { groups, needs, kept, room: if any { room_to_keep() } else { 0 } }
    }
    fn any(&self) -> bool {
        !self.needs.is_empty()
    }
    /// `wanted`: of group number k.
    fn note(&mut self, k: usize, wanted: &[Stretch]) {
        let groups = self.groups;
        needed_from_earlier(&groups[k], wanted, |at, size| {
            let from = group_at(groups, at).unwrap();
            self.needs[from].0.add(at - groups[from].held, size);
            self.needs[from].1 = k;
        });
    }
    /// What later groups need of this one, if there is anything.
    fn of(&self, k: usize) -> Option<&Ranges> {
        self.needs.get(k).map(|x| &x.0).filter(|x| !x.is_empty())
    }
    /// Whether there is room to set that aside.
    fn has_room_for(&mut self, k: usize) -> bool {
        let size: u64 = self.needs[k].0.iter().map(|s| s.size).sum();
        let fits = size <= self.room;
        self.room -= if fits { size } else { 0 };
        fits
    }
    /// Lets go of what nobody needs after group number k.
    fn done(&mut self, k: usize) {
        for (kept, (_, last)) in self.kept.iter_mut().zip(&self.needs) {
            if *last <= k
                && let Some(kept) = kept.take()
            {
                self.room += kept.data.len() as u64;
            }
        }
    }
    fn copy(&self, at: u64, to: &mut [u8]) -> Res {
        let from = group_at(self.groups, at).ok_or(Fault::Damaged)?;
        self.kept.get(from).and_then(Option::as_ref).ok_or(Fault::Damaged)?.copy(at, to)
    }
}

/// For tests: a PC whose memory is not good.
pub struct Faulty {
    /// So many stretches of groups are still finished before one bit in the next one is another one. Never if it is less than nothing.
    pub after: AtomicI64,
    /// Which byte that is: what is left of this number when it is divided by the size of the stretch.
    pub at: AtomicU64,
}
pub static FAULTY: Faulty = Faulty { after: AtomicI64::new(-1), at: AtomicU64::new(0) };
impl Faulty {
    fn is_ahead(&self) -> bool {
        self.after.load(Ordering::Relaxed) >= 0
    }
    /// # Safety
    /// The stretch is there, has at least one byte, and nobody else has it.
    unsafe fn meets(&self, stretch: *mut u8, size: u64) {
        if self.after.fetch_sub(1, Ordering::Relaxed) == 0 {
            *stretch.add((self.at.load(Ordering::Relaxed) % size) as usize) ^= 0x10;
        }
    }
}

/// Restores parts of a group that others copy from, which never takes a third group.
pub fn restore(c: &Container, g: &Group, which: &Ranges, job: Job, chained: bool) -> Res<Kept> {
    restore_with(&|b| c.read(g, b), g, which, job, chained)
}
fn restore_with(payload: &Payload, g: &Group, which: &Ranges, job: Job, chained: bool) -> Res<Kept> {
    let _span = trace::span("(restore again)");
    let wanted: Vec<Stretch> = heap::gather(which.iter());
    let mut memory = Buffer::<u8>::with_size(g.whole() as usize);
    let raw = Sent(memory.mut_ptr());
    let not_counted = AtomicU64::new(0);
    let earlier = |_: u64, _: &mut [u8]| Err(Fault::Damaged);
    let ends = Ends { raw: &|| Ok(raw.get()), payload, ready: &|_, _| Ok(()), earlier: &earlier, goes_on: false };
    // to ask for no part of a group means all of it, and that can take others
    if !wanted.is_empty() {
        decode_group(g, &wanted, ends, Job { bytes_done: &not_counted, ..job }, chained, None)?;
    }
    unsafe { Kept::new(g, which, raw.get(), job.pool) }
}

/// Reads files as if somebody extracted them, and says whether they are what they should be. `status` shows how far that is, if somebody wants to know.
pub fn read_back(c: &Container, files: &[Item], pool: &Pool, stop: &StopToken, status: Option<&Status>) -> Res {
    struct Judge;
    impl Target for Judge {
        unsafe fn write(&self, _: u32, _: u64, _: &[u8]) -> Res {
            Ok(())
        }
        fn close(&self, _: u32, good: bool) -> Res {
            if good { Ok(()) } else { Err(Fault::Damaged) }
        }
    }
    let _span = trace::span("(read back)");
    let own = Status::new(Phase::Finishing, stop);
    let status = status.unwrap_or(&own);
    let job = Job { pool, stop, bytes_done: &status.bytes_done };
    let items = heap::gather(0..files.len() as u32);
    decode_items(c, files, false, Request { items, target: &Judge, job, status, limit: None })
}

impl Kind for Own {
    /// The index has been checked: there is as much content as it says.
    fn sizes_are_certain(&self) -> bool {
        true
    }
    fn has_hashes(&self) -> bool {
        true
    }
    fn disk_fails(&self) -> bool {
        self.c.refused.any()
    }
    fn decode(&self, list: &Listing, request: Request) -> Res {
        decode_items(&self.c, &list.items, list.info.level >= Level::Maximum, request)
    }
    fn same(&self, files: Vec<Content>, stop: &StopToken) -> Res<Same> {
        self.c.versions.map_or_else(|| Ok(Same::default()), |v| (v.same)(&self.c, files, stop))
    }
    fn may_lack(&self) -> Option<Error> {
        let detail = self.c.book.as_ref().filter(|_| self.whole)?.why_lost()?;
        // not `Corrupt`: what has been extracted is in order
        Some(Error::new(Errc::NotFound, detail, self.c.file.path()))
    }
    fn all_there_is(&self) -> Res<Option<Vec<Item>>> {
        let all = self.c.versions.filter(|_| self.whole && self.c.book.is_some()).map(|v| (v.all_files)(&self.c));
        all.transpose()
    }
}
/// Restores some files. `chained`: see `decode_group()`. Ends at the first mistake, unless the target keeps a list of those.
pub fn decode_items(c: &Container, items: &[Item], chained: bool, request: Request) -> Res {
    if request.target.keeps_a_list() && request.limit.is_none() {
        return salvage::decode(c, items, chained, request);
    }
    decode_on(c, items, chained, request, Way { at: &AtomicUsize::new(0), groups: None, careful: false, once: false })
}
/// What `salvage` has to know, and what it knows.
pub struct Way<'a> {
    /// The group that is being restored; behind the last one when all of them are done.
    pub at: &'a AtomicUsize,
    /// Instead of those in the index.
    pub groups: Option<&'a [Group]>,
    /// What the disk does not read is damage like any other.
    pub careful: bool,
    /// Megabytes that are the same for certain are restored only once, see `Proven`. For whoever wants to know whether they are good, and not what is in them.
    pub once: bool,
}
type Payload<'a> = dyn Fn(usize) -> Res<Buffer<u8>> + Sync + 'a;
/// Ends at the first mistake.
pub fn decode_on(c: &Container, items: &[Item], chained: bool, request: Request, way: Way) -> Res {
    let _span = trace::span("(contents)");
    let Request { items: mut wanted, target, job, status, limit } = request;
    let item = |i: u32| &items[i as usize];
    wanted.retain(|&i| !item(i).folder && item(i).size != 0);
    wanted.sort_unstable_by_key(|&i| item(i).start);
    let check = limit.is_none();
    let size_of = |f: &Item| f.size.min(limit.unwrap_or(u64::MAX));
    let new = |i: &u32| State { left: AtomicU64::new(size_of(item(*i))), ..Default::default() };
    let mut states: Vec<State> = heap::gather(wanted.iter().map(new));
    let part_size = io::part_size();
    // which stretches of a group are wanted, and by whom; to be asked for one group after the other
    let parts_of = |g: &Group, first: &mut usize| {
        while wanted.get(*first).is_some_and(|&i| item(i).start + size_of(item(i)) <= g.start) {
            *first += 1;
        }
        let mut parts: Vec<Part> = Vec::new();
        for (state, &i) in wanted.iter().enumerate().skip(*first) {
            let f = item(i);
            if f.start >= g.end() {
                break;
            }
            let (a, b) = (f.start, f.start + size_of(f));
            if b > g.start {
                let (from, to) = (a.max(g.start), b.min(g.end()));
                parts.add(Part { offset: from - g.start, size: to - from, item_offset: from - a, item: i, state });
            }
        }
        parts
    };
    let groups = way.groups.unwrap_or(&c.index.groups);
    let load = |g: &Group, b: usize| if way.careful { c.read_what_is_left(g, b, job.stop) } else { c.read(g, b) };
    let bytes: u64 = wanted.iter().map(|&i| size_of(item(i))).sum();
    let help = Help::ask(symbols_for_card(groups).min(bytes));
    let mut lending = Lending::new(groups);
    let mut proven = (way.once && check && lending.any()).then(Proven::default);
    if lending.any() {
        let mut first = 0;
        for (k, g) in groups.iter().enumerate() {
            job.check()?;
            let mut parts = parts_of(g, &mut first);
            if let Some(proven) = &mut proven {
                let (leaves, others) = leaves_of(&parts);
                proven.add(groups, k, &leaves, &others);
                parts = without(parts, &proven.same(k));
            }
            if !parts.is_empty() {
                lending.note(k, &stretches(g, &parts));
            }
        }
    }
    proven.iter_mut().for_each(Proven::is_complete);
    let mut first = 0;
    let writers = OnceLock::new();
    for (k, g) in groups.iter().enumerate() {
        way.at.store(k, Ordering::Relaxed);
        job.check()?;
        let mut parts = parts_of(g, &mut first);
        if let Some(proven) = &proven {
            let same = proven.same(k);
            parts = without(parts, &same);
            for (leaf, checksum) in same {
                let (s, f) = (&mut states[leaf.file], wanted[leaf.file]);
                let more = (leaf.number + 1).saturating_sub(s.leaves.len());
                s.leaves.add_each((0..more).map(|_| AtomicU64::default()));
                *s.leaves[leaf.number].get_mut() = checksum;
                job.done(leaf.size);
                s.arrived(leaf.size, || Ok(()), f, item(f), target, status, check)?;
            }
        }
        if parts.is_empty() && lending.of(k).is_none() {
            continue;
        }
        let mut again: Vec<usize> = Vec::new();
        if lending.any() && !parts.is_empty() {
            // what there was no room for has to be restored once more, as much of it as this group needs
            let mut missing: Vec<(usize, Ranges)> = Vec::new();
            needed_from_earlier(g, &stretches(g, &parts), |at, size| {
                let from = group_at(groups, at).unwrap();
                if lending.kept[from].is_none() {
                    let i = missing.partition_point(|x| x.0 < from);
                    if missing.get(i).is_none_or(|x| x.0 != from) {
                        missing.make_room(1);
                        missing.insert(i, (from, Ranges::default()));
                    }
                    missing[i].1.add(at - groups[from].held, size);
                }
            });
            for (from, which) in missing {
                way.at.store(from, Ordering::Relaxed);
                let g = &groups[from];
                lending.kept[from] = Some(restore_with(&|b| load(g, b), g, &which, job, chained)?);
                again.add(from);
            }
            way.at.store(k, Ordering::Relaxed);
        }
        let keep = lending.of(k).is_some() && lending.has_room_for(k);
        if parts.is_empty() && !keep {
            continue; // whoever needs it will ask for it
        }
        for p in &parts {
            // the next group goes on where a leaf begins
            if check && p.item_offset % LEAF != 0 {
                return Err(Fault::Damaged);
            }
            let (s, f, until) = (&mut states[p.state], item(p.item), p.item_offset + p.size);
            if check && f.size > part_size {
                s.parts.grow(until, f.size, part_size);
            }
            // room for as many checksums as there is content, not for as many as a file claims to need
            let more = until.div_ceil(LEAF).saturating_sub(s.leaves.len() as u64);
            s.leaves.add_each((0..more as usize).map(|_| AtomicU64::default()));
        }
        // it is work as well
        status.bytes_opened.fetch_add(g.opened, Ordering::Relaxed);
        let of_group = OfGroup {
            load: &|b| load(g, b),
            g,
            items,
            target,
            request: Common { job, status, check, part_size },
            states: &states,
            parts: &parts,
            keep: lending.of(k).filter(|_| keep),
            lending: &lending,
            help: help.as_ref(),
            writers: &writers,
            // whoever knows of the damage hears of every file that has another checksum
            goes_on: check && way.groups.is_some(),
        };
        let kept = of_group.decode(chained)?;
        for from in again {
            lending.kept[from] = None;
        }
        if keep {
            lending.kept[k] = kept;
        }
        lending.done(k);
        if let Some(proven) = &proven {
            proven.learn(k, |x| states[x.file].leaves.get(x.number).map_or(0, |to| to.load(Ordering::Relaxed)));
        }
        for p in &parts {
            let s = &mut states[p.state];
            if *s.left.get_mut() == 0 {
                s.leaves = Vec::new();
            }
        }
    }
    way.at.store(groups.len(), Ordering::Relaxed);
    job.pool.trim_memory();
    for (s, &i) in states.iter().zip(&wanted) {
        let path = Path::new(&item(i).path);
        if s.bad.load(Ordering::Relaxed) {
            return Err(not_good(path).into());
        }
        // nobody writes to holes, so a file that lies over one never gets complete
        if s.left.load(Ordering::Relaxed) != 0 {
            return Err(Error::new(Errc::Corrupt, "Some file data is missing.", path).into());
        }
    }
    Ok(())
}

/// The megabytes that parts of files consist of, for `Proven`, and the places and sizes of all that it has no use for: small files are in an archive only once anyway.
fn leaves_of(parts: &[Part]) -> (Vec<Leaf>, Vec<(u64, u64)>) {
    let (mut leaves, mut others) = (Vec::new(), Vec::new());
    for p in parts {
        if p.item_offset % LEAF != 0 || (p.item_offset == 0 && p.size < LEAF) {
            others.add((p.offset, p.size));
            continue;
        }
        leaves.add_each((0..p.size).step_by(HASH_LEAF).map(|at| {
            let number = ((p.item_offset + at) / LEAF) as usize;
            Leaf { file: p.state, number, size: LEAF.min(p.size - at), at: p.offset + at }
        }));
    }
    (leaves, others)
}
/// What is left of these parts of files without some megabytes of them, in more parts if these lie in between. Both are sorted.
fn without(parts: Vec<Part>, same: &[(Leaf, u64)]) -> Vec<Part> {
    if same.is_empty() {
        return parts;
    }
    let (mut left, mut same) = (Vec::new(), same.iter().map(|x| x.0).peekable());
    for p in parts {
        let (mut from, end) = (p.offset, p.offset + p.size);
        let mut add = |from: u64, to: u64| {
            if from < to {
                left.add(Part { offset: from, size: to - from, item_offset: p.item_offset + (from - p.offset), ..p });
            }
        };
        while let Some(x) = same.next_if(|x| x.at < end) {
            add(from, x.at);
            from = x.at + x.size;
        }
        add(from, end);
    }
    left
}
/// Everything if that is what the parts are together.
fn stretches(g: &Group, parts: &[Part]) -> Vec<Stretch> {
    let covered: u64 = parts.iter().map(|p| p.size).sum();
    let some = parts.iter().filter(|_| covered < g.raw_size);
    heap::gather(some.map(|p| Stretch { offset: p.offset, size: p.size }))
}

#[derive(Clone, Copy)]
struct Common<'a> {
    job: super::group::Job<'a>,
    status: &'a super::progress::Status,
    /// Whether checksums are made.
    check: bool,
    part_size: u64,
}
struct OfGroup<'a> {
    load: &'a Payload<'a>,
    g: &'a Group,
    items: &'a [Item],
    target: &'a dyn Target,
    request: Common<'a>,
    states: &'a [State],
    /// Sorted by offset; they do not overlap. There may be none if later groups need something.
    parts: &'a [Part],
    /// What to set aside for them.
    keep: Option<&'a Ranges>,
    lending: &'a Lending<'a>,
    help: Option<&'a Help>,
    /// Made when somebody needs them, see `OfGroup::writers()`.
    writers: &'a OnceLock<Option<Pool>>,
    /// See `Ends`.
    goes_on: bool,
}
/// How much is still to come of every part of the group, and of every leaf of those that have several.
struct Left {
    parts: Vec<AtomicU64>,
    /// Of every part, its place in `leaves`; and the end.
    first: Vec<usize>,
    leaves: Vec<AtomicU32>,
}
impl Left {
    fn new(parts: &[Part]) -> Self {
        let mut left = Self { parts: heap::list(parts.len()), first: heap::list(parts.len() + 1), leaves: Vec::new() };
        left.first.push(0);
        for p in parts {
            left.parts.push(AtomicU64::new(p.size));
            if p.size > LEAF {
                let sizes = (0..p.size).step_by(HASH_LEAF).map(|at| AtomicU32::new(LEAF.min(p.size - at) as u32));
                left.leaves.add_each(sizes);
            }
            left.first.push(left.leaves.len());
        }
        left
    }
    /// None for small ones.
    fn leaves_of(&self, part: usize) -> Option<&[AtomicU32]> {
        Some(&self.leaves[self.first[part]..self.first[part + 1]]).filter(|x| !x.is_empty())
    }
}

impl OfGroup<'_> {
    /// Threads that write and close small files. The system, or a virus scanner, holds up whoever closes a file, for longer than it takes to restore one: with
    /// thousands of files the processor had little to do for most of the time, and what comes last in a group only began when all of them had been closed.
    fn writers(&self) -> Option<&Pool> {
        const MANY_FILES: usize = 64;
        let threads = self.request.job.pool.size();
        if threads < MANY_THREADS || self.parts.len() < MANY_FILES || !self.target.makes_wait() {
            return None;
        }
        self.writers.get_or_init(|| Pool::new(threads as u32).ok()).as_ref()
    }
    fn done_with(&self, p: &Part, part: usize) {
        let needed = &self.states[p.state].parts;
        if !needed.is_empty() && needed.drop(part) {
            self.target.let_go(p.item, part);
        }
    }

    fn decode(&self, chained: bool) -> Res<Option<Kept>> {
        let (g, parts, target) = (self.g, self.parts, self.target);
        let Common { job, status, check, part_size } = self.request;
        let mut wanted = stretches(g, parts);
        if let Some(keep) = self.keep
            && (parts.is_empty() || !wanted.is_empty())
        {
            wanted.add_each(keep.iter());
        }
        // Where the group goes: a group that is all one file is decoded straight into that file. To make room for a big file,
        // or to get rid of the one that is in its place, takes a moment, in which the decoding can already begin.
        let one_file = check && parts.len() == 1 && parts[0].size == g.raw_size && g.opened == 0;
        let room = Room::default();
        let place = || {
            let direct = || if one_file { target.direct(parts[0].item, parts[0].item_offset) } else { Ok(None) };
            room.get(g.whole() as usize, direct)
        };
        let left = Left::new(parts);
        let enough = AtomicBool::new(false);
        std::thread::scope(|scope| {
            /// Whatever happens, the thread below does not keep others waiting.
            struct Enough<'a>(&'a AtomicBool);
            impl Drop for Enough<'_> {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::Relaxed);
                }
            }
            let _enough = Enough(&enough);
            let early = Mutex::new(None);
            if g.raw_size >= 1 << 20 {
                let begin = || {
                    // whoever needs it will try again if this fails, and report it
                    let _ = attempt(|| {
                        let (at, direct) = place()?;
                        if !direct || job.pool.size() < MANY_THREADS {
                            return Ok(());
                        }
                        let p = &parts[0];
                        let needed = &self.states[p.state].parts;
                        let (mut from, end) = (p.item_offset, p.item_offset + p.size);
                        while from < end {
                            let part = (from / part_size) as usize;
                            let to = end.min((part as u64 + 1) * part_size);
                            if needed.is_empty() || needed.hold(part) {
                                let at = unsafe { at.add((from - p.item_offset) as usize) };
                                let r = attempt(|| {
                                    unsafe { bring_in(at, to - from, &enough) };
                                    Ok(())
                                });
                                self.done_with(p, part);
                                r?;
                            }
                            from = to;
                        }
                        Ok(())
                    });
                };
                let thread = std::thread::Builder::new().name("furl bring in".into()).spawn_scoped(scope, begin);
                *lock(&early) = thread.ok();
            }

            // A file that is complete is closed, and if the group has been made right in it, that takes the memory away. So whoever
            // still wants to read from there afterwards counts as one more byte to come.
            let one_less = |p: &Part, n: u64| -> Res {
                let first = || {
                    if one_file && let Some(early) = lock(&early).take() {
                        enough.store(true, Ordering::Relaxed);
                        let _ = early.join();
                    }
                    Ok(())
                };
                let f = &self.items[p.item as usize];
                self.states[p.state].arrived(n, first, p.item, f, target, status, check)
            };
            let stays = one_file && self.keep.is_some();
            if stays {
                self.states[parts[0].state].left.fetch_add(1, Ordering::Relaxed);
            }

            // Every stretch goes out as soon as it is there, by the thread that has it in its cache. Checksums need whole
            // leaves; the thread that brings the last bytes of one computes it. Small files wait until they are complete and are
            // written at once, by whoever has time to wait for the system.
            let data_of = |p: &Part, raw: *mut u8, at: u64, n: u64| unsafe {
                core::slice::from_raw_parts(raw.add((p.offset + at) as usize), n as usize)
            };
            let finish_small = |i: usize| -> Res {
                let (p, s) = (&parts[i], &self.states[parts[i].state]);
                let (raw, direct) = place()?;
                let data = data_of(p, raw, 0, p.size);
                if check {
                    s.leaves[(p.item_offset / LEAF) as usize].store(hash_leaf(data, 0), Ordering::Relaxed);
                }
                if !direct {
                    unsafe { target.write(p.item, p.item_offset, data) }?;
                }
                if check {
                    self.done_with(p, (p.item_offset / part_size) as usize);
                }
                one_less(p, p.size)
            };
            let finish_small = &finish_small;
            let writers = self.writers();
            let writing = Agenda::new(writers.unwrap_or(job.pool));
            let arrived = |i: usize, at: u64, n: u64| -> Res {
                let (p, s) = (&parts[i], &self.states[parts[i].state]);
                let leaves = left.leaves_of(i);
                if let Some(leaves) = leaves {
                    let (raw, direct) = place()?;
                    // the stretch is complete, and so is what the counters below say
                    let data = |at: u64, n: u64| data_of(p, raw, at, n);
                    let leaf_at = (p.item_offset / LEAF) as usize;
                    if !direct {
                        // the memory stays until the group is done
                        unsafe { target.write(p.item, p.item_offset + at, data(at, n)) }?;
                    }
                    let mut x = at;
                    while check && x < at + n {
                        let k = x / LEAF;
                        let end = (at + n).min((k + 1) * LEAF);
                        let bytes = (end - x) as u32;
                        if leaves[k as usize].fetch_sub(bytes, Ordering::AcqRel) == bytes {
                            let h = hash_leaf(data(k * LEAF, LEAF.min(p.size - k * LEAF)), 0);
                            s.leaves[leaf_at + k as usize].store(h, Ordering::Relaxed);
                            self.done_with(p, ((p.item_offset + k * LEAF) / part_size) as usize);
                        }
                        x = end;
                    }
                }
                if left.parts[i].fetch_sub(n, Ordering::AcqRel) != n {
                    return Ok(());
                }
                if leaves.is_some() {
                    return one_less(p, p.size);
                }
                if writers.is_none() {
                    return finish_small(i);
                }
                writing.add(move |_| finish_small(i));
                Ok(())
            };
            let ready = |offset: u64, size: u64| {
                if FAULTY.is_ahead() && size != 0 {
                    unsafe { FAULTY.meets(place()?.0.add(offset as usize), size) };
                }
                let first = parts.partition_point(|p| p.offset + p.size <= offset);
                for (i, p) in parts.iter().enumerate().skip(first).take_while(|(_, p)| p.offset < offset + size) {
                    job.check()?; // there can be thousands of small files in it
                    let (a, b) = (offset.max(p.offset), (offset + size).min(p.offset + p.size));
                    arrived(i, a - p.offset, b - a)?;
                }
                Ok(())
            };
            // Compressed blocks are read when they are needed, by the thread that needs them. A mapping of the archive would
            // bring more work with it than the copying, and most of that in the end, when nobody else has anything to do.
            let payload = |b: usize| {
                let _span = trace::span("read");
                status.bytes_packed.fetch_add(g.blocks[b].size.into(), Ordering::Relaxed);
                (self.load)(b)
            };
            // what repeats are copied from is needed until all of them have been made, and what is kept until it is
            let mut sources: Vec<usize> = Vec::new();
            if one_file && !self.states[parts[0].state].parts.is_empty() {
                let from = parts[0].item_offset;
                let mut is_source = vec![false; ((from + g.raw_size - 1) / part_size + 1) as usize];
                let mut needs = |offset: u64, size: u64| {
                    let (first, last) = ((from + offset) / part_size, (from + offset + size - 1) / part_size);
                    is_source[first as usize..=last as usize].fill(true);
                };
                for c in g.repeats.iter().filter(|c| !c.is_hole() && !c.is_far()) {
                    needs(c.from as u64, c.size);
                }
                self.keep.iter().flat_map(|x| x.iter()).for_each(|s| needs(s.offset, s.size));
                let needed = &self.states[parts[0].state].parts;
                sources.extend((0..is_source.len()).filter(|&part| is_source[part] && needed.hold(part)));
            }
            let raw = || place().map(|(at, _)| at);
            let earlier = |at: u64, to: &mut [u8]| self.lending.copy(at, to);
            let ends = Ends { raw: &raw, payload: &payload, ready: &ready, earlier: &earlier, goes_on: self.goes_on };
            let kept = std::thread::scope(|scope| -> Res<Option<Kept>> {
                /// Whatever happens, those who write do not wait for more.
                struct End<'a, 'b>(&'a Agenda<'b>);
                impl Drop for End<'_, '_> {
                    fn drop(&mut self) {
                        self.0.come_back(|| Ok(()));
                    }
                }
                writing.send_away();
                let end = End(&writing);
                let written = match writers {
                    Some(_) => Some(Aside::new(scope, || writing.run(0, usize::MAX, |_| Ok(())))?),
                    None => None,
                };
                let restored = decode_group(g, &wanted, ends, job, chained, self.help).and_then(|()| match self.keep {
                    Some(which) => unsafe { Kept::new(g, which, raw()?, job.pool) }.map(Some),
                    None => Ok(None),
                });
                drop(end);
                written.map_or(Ok(()), Aside::get).and(restored)
            })?;
            for part in sources {
                self.done_with(&parts[0], part);
            }
            if stays {
                one_less(&parts[0], 1)?;
            }
            Ok(kept)
        })
    }
}
