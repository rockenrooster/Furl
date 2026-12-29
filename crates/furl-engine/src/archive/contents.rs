//! What archives of all kinds have in common once it is known what is in them: choosing files, names that the disk takes,
//! files that are in the way, folders, links, times and marks. How the contents are decoded is up to each kind.
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::attributes::is_link;
use super::group::Job;
use super::index::Item;
use super::io::{self, File, FrontToBack, Mapping, NewFile, Occupant};
use super::other::other_parts;
use super::progress::{Status, reporting};
use crate::base::hash::{HASH_LEAF, hash_combine, hash_leaf};
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, attempt, lock};
use crate::base::{Buffer, Fault, Handed, Res, topology, trace};
use crate::*;

/// `wanted`: 0 for all processors.
pub fn thread_count(wanted: u32) -> u32 {
    let all = topology::processor_count();
    if wanted == 0 { all } else { wanted.min(4 * all) }
}

/// Where decoded files go.
pub trait Target: Sync {
    /// A stretch of the content of `item`. Called from many threads; stretches do not overlap.
    ///
    /// # Safety
    /// If the sizes of the archive are certain, the data stays where it is until the item is closed.
    unsafe fn write(&self, item: u32, offset: u64, data: &[u8]) -> Res;
    /// Memory that is the content of `item` from `offset` on, if there is such a thing. Data that is decoded right into it
    /// does not go through `write()`.
    fn direct(&self, _item: u32, _offset: u64) -> Res<Option<*mut u8>> {
        Ok(None)
    }
    /// Bytes [part * n, (part + 1) * n) of an item are complete, with n = `io::part_size()`, and nobody is going to look at
    /// them again.
    fn let_go(&self, _item: u32, _part: usize) {}
    /// The whole content has been written and its checksum agrees (or not).
    fn close(&self, item: u32, good: bool) -> Res;
    /// Nothing comes for this item, or nothing more, and why.
    fn refuse(&self, _item: u32, _why: Error) -> Res {
        Ok(())
    }
    /// The content of an item that is not closed comes once more, from the beginning. Nobody writes while this is called.
    fn again(&self, _item: u32) -> Res {
        Ok(())
    }
    /// Whether it tells its owner which items were refused or not good. If not, the first one is an error.
    fn keeps_a_list(&self) -> bool {
        false
    }
    /// Whether the archive itself is of interest, and not only the files in it.
    fn is_a_test(&self) -> bool {
        false
    }
    /// Whether the system takes a while to write and close an item. Then there is something else to do meanwhile.
    fn makes_wait(&self) -> bool {
        false
    }
}

/// What is in an archive.
pub struct Listing {
    pub path: PathBuf,
    pub items: Vec<Item>,
    /// Entry -> item.
    pub order: Vec<u32>,
    pub entries: Vec<Entry>,
    pub info: ArchiveInfo,
}
impl Listing {
    /// Lists the items and counts them. Paths must be plain and unique.
    pub fn new(path: PathBuf, items: Vec<Item>, mut info: ArchiveInfo) -> Self {
        let mut order: Vec<u32> = heap::gather(0..items.len() as u32);
        order.sort_unstable_by(|&a, &b| items[a as usize].path.cmp(&items[b as usize].path));
        let mut entries = heap::list(items.len());
        for &i in &order {
            let f = &items[i as usize];
            entries.push(Entry {
                path: f.path.clone(),
                kind: if f.folder { EntryKind::Folder } else { EntryKind::File },
                size: f.size,
                packed: 0,
                modified: f.modified,
                attributes: f.attributes,
                checksum: f.checksum,
            });
            info.files += u32::from(!f.folder);
            info.folders += u32::from(f.folder);
            info.bytes_unpacked += f.size;
        }
        Self { path, items, order, entries, info }
    }
    pub fn item(&self, i: u32) -> &Item {
        &self.items[i as usize]
    }
}

/// What to decode and how.
pub struct Request<'a> {
    /// Not in any order, folders and empty files among them.
    pub items: Vec<u32>,
    pub target: &'a dyn Target,
    pub job: Job<'a>,
    pub status: &'a Status,
    /// Cuts every item short and turns the checksums off.
    pub limit: Option<u64>,
}

/// What each kind of archive does itself.
pub trait Kind: Send + Sync {
    /// Decodes the content of some items and hands it to the target.
    fn decode(&self, list: &Listing, request: Request) -> Res;
    /// Files without content come into being without `decode()`. Links have none either, but are refused there.
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        list.item(item).size != 0
    }
    /// Whether files are sure to become as large as their items say. If not, no space is set aside for them.
    fn sizes_are_certain(&self) -> bool;
    /// Whether the checksums of the files are those of `hash_combine()`.
    fn has_hashes(&self) -> bool {
        false
    }
    /// The files that a test looks at, if there are others than those in the list. An error if it is clear without looking that something
    /// is missing.
    fn all_there_is(&self) -> Res<Option<Vec<Item>>> {
        Ok(None)
    }
    /// Whether nobody knows of a file that it is good before all of the archive has been read: the checksum of a TAR.GZ file is at its end.
    fn tells_in_the_end(&self) -> bool {
        false
    }
    /// For whoever wants all of it, or a whole folder: why something may be missing in what the archive lists, if `decode()` does not say so.
    fn may_lack(&self) -> Option<Error> {
        None
    }
    /// The files that the archive lies in besides the first one, as far as their names do not tell.
    fn more_files(&self) -> Vec<PathBuf> {
        Vec::new()
    }
}

/// Some paths and everything below them, as the system compares names. What somebody chooses in an archive has to be the same for
/// extracting as for deleting, so both ask here.
#[derive(Default)]
pub struct Family {
    paths: HashSet<String>,
    /// Paths can have thousands of levels, but only so many different lengths are of interest.
    lengths: BTreeSet<usize>,
}
impl Family {
    pub fn add(&mut self, path: &str) {
        let key = io::key_of(path);
        self.lengths.insert(key.len());
        self.paths.make_room();
        self.paths.insert(key);
    }
    /// `key`: from `io::key_of()`.
    pub fn has(&self, key: &str) -> bool {
        self.paths.contains(key) || self.has_below(key)
    }
    /// Only what lies in one of these folders.
    fn has_below(&self, key: &str) -> bool {
        let is_below = |n: usize| key.as_bytes().get(n) == Some(&b'/') && self.paths.contains(&key[..n]);
        self.lengths.iter().any(|&n| is_below(n))
    }
    /// If all of these are folders: a file with the name of one stands beside it, and nobody has meant that.
    pub fn has_in_folders(&self, key: &str, is_folder: bool) -> bool {
        if is_folder { self.has(key) } else { self.has_below(key) }
    }
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }
}

/// What a path is called in a folder that it lies in, as the system compares names. `prefix`: the folder with a slash behind it, or nothing.
fn below<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    path.strip_prefix(prefix).or_else(|| {
        // names of the same letters need not be of the same length if these are large in one and small in the other
        let (end, _) = path.match_indices('/').nth(prefix.matches('/').count() - 1)?;
        (io::key_of(&path[..=end]) == io::key_of(prefix)).then(|| &path[end + 1..])
    })
}

/// An open archive.
pub struct Contents<K> {
    pub list: Listing,
    pub kind: K,
}

impl<K: Kind> Archive for Contents<K> {
    fn path(&self) -> &Path {
        &self.list.path
    }
    fn info(&self) -> &ArchiveInfo {
        &self.list.info
    }
    fn entries(&self) -> &[Entry] {
        &self.list.entries
    }
    fn extract(
        &self, which: &[u32], destination: &Path, options: &ExtractOptions<'_>, progress: Option<ProgressFn<'_>>,
        stop: &StopToken,
    ) -> Result<Stats> {
        let status = Status::new(Phase::Extracting, stop);
        let work = || attempt(|| self.extract_files(which, destination, options, &status, stop));
        reporting(&status, progress, work).map_err(|e| e.into_error(&self.list.path))
    }
    fn test_with_threads(&self, threads: u32, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats> {
        let status = Status::new(Phase::Testing, stop);
        let work = || attempt(|| self.test_files(threads, &status, stop));
        reporting(&status, progress, work).map_err(|e| e.into_error(&self.list.path))
    }
    fn read(&self, entry: u32, limit: u64) -> Result<Vec<u8>> {
        attempt(|| self.read_file(entry, limit)).map_err(|e| e.into_error(&self.list.path))
    }
}

impl<K: Kind> Contents<K> {
    /// A folder brings everything below it.
    fn choose(&self, which: &[u32]) -> Res<Vec<u32>> {
        let entries = &self.list.entries;
        if which.is_empty() {
            return Ok(heap::gather(0..entries.len() as u32));
        }
        let mut on = heap::filled(false, entries.len());
        let mut folders = Family::default();
        for &e in which {
            *on.get_mut(e as usize).ok_or(Errc::InvalidArgument)? = true;
            if entries[e as usize].is_folder() {
                folders.add(&entries[e as usize].path);
            }
        }
        if !folders.is_empty() {
            // "Docs/a" and "docs/b" lie in the same folder on Windows, but far from each other in this list
            for (x, on) in entries.iter().zip(&mut on).filter(|(_, on)| !**on) {
                *on = folders.has_in_folders(&io::key_of(&x.path), x.is_folder());
            }
        }
        Ok(heap::gather((0..entries.len() as u32).filter(|&e| on[e as usize])))
    }

    fn extract_files(
        &self, which: &[u32], destination: &Path, options: &ExtractOptions<'_>, status: &Status, stop: &StopToken,
    ) -> Res<Stats> {
        let list = &self.list;
        let mut stats = Stats::default();
        let mut target = FileTarget {
            outs: Vec::new(),
            skipped: Mutex::new(Vec::new()),
            web_mark: if options.keep_web_mark { io::web_mark(&list.path) } else { Vec::new() },
            list,
            names: Mutex::default(),
            asking: Mutex::new(false),
            files: AtomicU32::new(0),
            bytes: AtomicU64::new(0),
            certain: self.kind.sizes_are_certain(),
            options,
            status,
            links: Mutex::new(Vec::new()),
            late: self.kind.tells_in_the_end().then(Default::default),
            own: heap::gather(
                core::iter::once(list.path.clone())
                    .chain(other_parts(&list.path))
                    .chain(self.kind.more_files())
                    .filter_map(|p| io::in_the_way(&p).map(|(size, _)| (p, size))),
            ),
        };
        target.outs = heap::gather(list.items.iter().map(|_| Out::default()));
        let mut prefix = options.strip_prefix.clone();
        if !prefix.is_empty() && !prefix.ends_with('/') {
            prefix.push('/');
        }
        let mut folders = BTreeSet::from([destination.to_path_buf()]);
        let mut folder_items: Vec<(PathBuf, u32)> = Vec::new();
        let (mut files, mut bytes): (Vec<u32>, u64) = (Vec::new(), 0);
        for e in self.choose(which)? {
            let i = list.order[e as usize];
            let item = list.item(i);
            let Some(name) = below(&item.path, &prefix) else { continue };
            let p = io::local_path(destination, name);
            if item.folder {
                folders.insert(p.clone());
                folder_items.add((p, i));
            } else {
                if let Some(folder) = p.parent() {
                    folders.insert(folder.to_path_buf());
                }
                target.outs[i as usize].path = p;
                files.add(i);
                bytes += item.size;
            }
        }
        status.bytes_total.store(bytes, Ordering::Relaxed);
        status.files_total.store(files.len() as u32, Ordering::Relaxed);
        let mut names = Names::default();
        for p in &folders {
            names.add_folder(p);
        }
        for &i in &files {
            let path = &mut target.outs[i as usize].path;
            *path = names.add_file(core::mem::take(path));
        }
        target.names = Mutex::new(names);

        let mut ways = Ways::default();
        // in a folder that has only been made now nothing can be in the way
        let mut old_folders: HashSet<PathBuf> = HashSet::new();
        for p in &folders {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            let made = if ways.stay_below(destination, p) { io::make_folder(p) } else { Err(leads_away(p)) };
            match made {
                Ok(true) => {}
                Ok(false) => {
                    old_folders.make_room();
                    old_folders.insert(p.clone());
                }
                Err(e) if p == destination || e.code == Errc::DiskFull => return Err(e.into()),
                // a name that the disk does not take must not keep the others from being extracted
                Err(e) => stats.skipped.add(Skipped { path: p.clone(), reason: io::about_the_name(e) }),
            }
        }
        let beside_others = |path: &Path| path.parent().is_some_and(|p| old_folders.contains(p));
        let pool = Pool::new(thread_count(options.threads))?;
        let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };

        // files that are there already, with the same contents
        let same: Vec<AtomicBool> = heap::gather(files.iter().map(|_| AtomicBool::new(false)));
        if options.compare && self.kind.has_hashes() && !old_folders.is_empty() {
            pool.each(files.len(), Priority::Normal, |k| {
                let (item, path) = (list.item(files[k]), &target.outs[files[k] as usize].path);
                let may_be =
                    !is_link(item.attributes) && beside_others(path) && io::size_of_plain(path) == Some(item.size);
                same[k].store(may_be && has_contents(path, item, &job)?, Ordering::Relaxed);
                Ok(())
            })?;
        }
        // A file may stand where a folder was wanted. It must keep its own attributes and times.
        if !stats.skipped.is_empty() {
            for s in &stats.skipped {
                folders.remove(&s.path);
            }
            folder_items.retain(|(path, _)| folders.contains(path));
        }

        // files that are in the way
        let mut todo: Vec<u32> = Vec::new();
        for (&i, same) in files.iter().zip(&same) {
            if same.load(Ordering::Relaxed) {
                target.is_there(i);
                stats.unchanged += 1;
                continue;
            }
            if options.on_conflict.is_some()
                && beside_others(&target.outs[i as usize].path)
                && let Some(there) = io::occupant(&target.outs[i as usize].path)
                && target.ask(i, there)? == Conflict::Skip
            {
                status.files_done.fetch_add(1, Ordering::Relaxed);
                status.bytes_done.fetch_add(list.item(i).size, Ordering::Relaxed);
                continue;
            }
            todo.add(i);
        }
        if !io::HAS_LINKS {
            for i in todo.extract_if(.., |i| is_link(list.item(*i).attributes)) {
                target.refuse(i, Error::new(Errc::Unsupported, "Links are not extracted.", ""))?;
                status.files_done.fetch_add(1, Ordering::Relaxed);
                status.bytes_done.fetch_add(list.item(i).size, Ordering::Relaxed);
            }
        }
        if !ways.away.is_empty() {
            let is_away =
                |i: u32| target.outs[i as usize].path.parent().is_some_and(|p| ways.lead_away(destination, p));
            for i in todo.extract_if(.., |i| is_away(*i)) {
                target.refuse(i, leads_away(Path::new("")))?;
                status.files_done.fetch_add(1, Ordering::Relaxed);
                status.bytes_done.fetch_add(list.item(i).size, Ordering::Relaxed);
            }
            folder_items.retain(|(p, _)| !ways.lead_away(destination, p));
        }
        let target = target;
        // empty files have no content that would bring them into being
        let empty: Vec<u32> = heap::gather(todo.iter().copied().filter(|&i| !self.kind.has_content(list, i)));
        pool.each(empty.len(), Priority::Normal, |k| {
            job.check()?;
            target.opened(empty[k])?;
            target.close(empty[k], true)?;
            status.files_done.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })?;
        self.kind.decode(list, Request { items: todo, target: &target, job, status, limit: None })?;
        target.place_late_ones()?;
        target.make_links()?;
        (stats.files, stats.bytes_in) = (target.files.load(Ordering::Relaxed), target.bytes.load(Ordering::Relaxed));
        for (path, i) in folder_items.iter().rev() {
            if options.restore_attributes {
                io::set_attributes(path, list.item(*i).attributes);
            }
            if options.restore_times {
                let _ = io::set_folder_times(path, list.item(*i).modified);
            }
        }
        stats.folders = folder_items.len() as u32;
        stats.bytes_packed = list.info.bytes_packed;
        stats.skipped.append(&mut lock(&target.skipped));
        if (which.is_empty() || !folder_items.is_empty())
            && let Some(reason) = self.kind.may_lack()
        {
            stats.skipped.add(Skipped { path: list.path.clone(), reason });
        }
        stats.seconds = status.seconds();
        Ok(stats)
    }

    fn test_files(&self, threads: u32, status: &Status, stop: &StopToken) -> Res<Stats> {
        /// Those that are not good, each once, and why.
        #[derive(Default)]
        struct Nowhere(Mutex<BTreeMap<u32, Error>>);
        impl Target for Nowhere {
            unsafe fn write(&self, _: u32, _: u64, _: &[u8]) -> Res {
                Ok(())
            }
            fn close(&self, i: u32, good: bool) -> Res {
                if good { Ok(()) } else { self.refuse(i, not_good(Path::new(""))) }
            }
            fn refuse(&self, i: u32, why: Error) -> Res {
                lock(&self.0).entry(i).or_insert(why);
                Ok(())
            }
            fn keeps_a_list(&self) -> bool {
                true
            }
            fn is_a_test(&self) -> bool {
                true
            }
        }
        let info = &self.list.info;
        let more = self.kind.all_there_is()?.map(|items| Listing {
            path: self.list.path.clone(),
            items,
            order: Vec::new(),
            entries: Vec::new(),
            info: info.clone(),
        });
        let list = more.as_ref().unwrap_or(&self.list);
        let (files, bytes) = match &more {
            Some(x) => (x.items.len() as u32, x.items.iter().map(|x| x.size).sum()),
            None => (info.files, info.bytes_unpacked),
        };
        status.bytes_total.store(bytes, Ordering::Relaxed);
        status.files_total.store(files, Ordering::Relaxed);
        let pool = Pool::new(thread_count(threads))?;
        let items = heap::gather(0..list.items.len() as u32);
        let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };
        let nowhere = Nowhere::default();
        self.kind.decode(list, Request { items, target: &nowhere, job, status, limit: None })?;
        let bad = nowhere.0.into_inner().unwrap_or_else(|e| e.into_inner());
        // in a ZIP file that can be a folder as well
        let lost = bad.keys().map(|&i| list.item(i)).filter(|x| !x.folder);
        let (lost_files, lost_bytes) = lost.fold((0, 0), |(n, bytes), x| (n + 1, bytes + x.size));
        let mut skipped: Vec<Skipped> = heap::gather(
            bad.iter().map(|(&i, why)| Skipped { path: PathBuf::from(&list.item(i).path), reason: why.clone() }),
        );
        // several versions can have a file of the same name
        skipped.sort_unstable_by(|a, b| a.path.cmp(&b.path)); // the other one asks for memory of its own
        skipped.dedup_by(|a, b| a.path == b.path);
        Ok(Stats {
            files: files - lost_files,
            folders: info.folders,
            bytes_in: bytes - lost_bytes,
            bytes_packed: info.bytes_packed,
            skipped,
            seconds: status.seconds(),
            ..Default::default()
        })
    }

    fn read_file(&self, entry: u32, limit: u64) -> Res<Vec<u8>> {
        struct Memory(Handed<Vec<u8>>, u64);
        impl Target for Memory {
            unsafe fn write(&self, _: u32, offset: u64, data: &[u8]) -> Res {
                assert!(offset <= self.1 && data.len() as u64 <= self.1 - offset);
                // stretches do not overlap
                let to = self.0.see().as_ptr().cast_mut().add(offset as usize);
                core::ptr::copy_nonoverlapping(data.as_ptr(), to, data.len());
                Ok(())
            }
            fn close(&self, _: u32, _: bool) -> Res {
                Ok(())
            }
        }
        let list = &self.list;
        let e = list.entries.get(entry as usize).filter(|e| !e.is_folder()).ok_or(Errc::InvalidArgument)?;
        let n = e.size.min(limit);
        let size = usize::try_from(n).map_err(|_| Fault::NoMemory)?;
        let memory = Memory(Handed::new(heap::filled(0, size)), n);
        let (pool, stop) = (Pool::new(thread_count(0))?, StopToken::new());
        let status = Status::new(Phase::Extracting, &stop);
        let job = Job { pool: &pool, stop: &stop, bytes_done: &status.bytes_done };
        let items = vec![list.order[entry as usize]];
        let limit = (n < e.size).then_some(n);
        self.kind.decode(list, Request { items, target: &memory, job, status: &status, limit })?;
        Ok(core::mem::take(unsafe { memory.0.get() }))
    }
}

/// The files and folders that extracting makes. Names that differ in the archive can be the same on the disk, like "a."
/// and "a_", and what gets another name because it is in the way must not be in the way of others.
#[derive(Default)]
struct Names(HashMap<OsString, u32>); // by key, with the number to try next
impl Names {
    fn key(p: &Path) -> OsString {
        io::key_of_path(p)
    }
    /// False if somebody has it already.
    fn take(&mut self, p: &Path) -> bool {
        let mut new = false;
        self.0.make_room();
        self.0.entry(Self::key(p)).or_insert_with(|| {
            new = true;
            2
        });
        new
    }
    fn add_folder(&mut self, p: &Path) {
        self.take(p);
    }
    /// The path if nobody has it yet, else "name (2)" and so on.
    fn add_file(&mut self, p: PathBuf) -> PathBuf {
        if self.take(&p) { p } else { self.other(&p, false) }
    }
    /// Another name for a file that has been added, one that is not on the disk either.
    fn other(&mut self, p: &Path, look_at_disk: bool) -> PathBuf {
        let (key, name) = (Self::key(p), p.file_name().unwrap_or_default().to_string_lossy());
        loop {
            let next = self.0.get_mut(&key).unwrap();
            let q = p.with_file_name(io::numbered(&name, *next));
            *next += 1;
            if !(look_at_disk && io::in_the_way(&q).is_some()) && self.take(&q) {
                return q;
            }
        }
    }
}

/// Folders below the one that everything goes to. An archive may have left a link among them that leads to another place, and the next one files
/// that would go through it.
#[derive(Default)]
struct Ways {
    fine: HashSet<PathBuf>,
    away: HashSet<PathBuf>,
}
impl Ways {
    /// Whether no part of a path is a link, as far as it is there already.
    fn stay_below(&mut self, top: &Path, p: &Path) -> bool {
        if !io::HAS_LINKS {
            return true;
        }
        let new = p.ancestors().take_while(|a| *a != top && !self.fine.contains(*a));
        let link = new.filter(|a| a.is_symlink()).last();
        self.away.make_room();
        self.fine.make_room();
        match link {
            Some(link) => self.away.insert(link.into()),
            None => self.fine.insert(p.into()),
        };
        link.is_none()
    }
    fn lead_away(&self, top: &Path, p: &Path) -> bool {
        p.ancestors().take_while(|a| *a != top).any(|a| self.away.contains(a))
    }
}
/// Whether a file has these contents. If it cannot be read, or not as a whole, it does not.
fn has_contents(path: &Path, item: &Item, job: &Job) -> Res<bool> {
    let Ok(file) = File::open(path) else { return Ok(false) };
    let (mut leaves, mut room, mut at) = (Vec::new(), Buffer::<u8>::new(), 0);
    room.resize(item.size.min(HASH_LEAF as u64) as usize);
    while at < item.size {
        job.check()?;
        let leaf = &mut room[..(item.size - at).min(HASH_LEAF as u64) as usize];
        if !file.read_at(at, leaf).is_ok_and(|n| n == leaf.len()) {
            return Ok(false);
        }
        leaves.add(hash_leaf(leaf, 0));
        at += leaf.len() as u64;
    }
    // an empty one has no checksum
    Ok(file.size().is_ok_and(|n| n == item.size)
        && (item.size == 0 || hash_combine(&leaves, item.size) == item.checksum))
}
fn leads_away(path: &Path) -> Error {
    Error::new(Errc::Unsupported, "A link that is there already leads to another place.", path)
}

#[derive(Default)]
struct Out {
    /// Where it belongs.
    path: PathBuf,
    /// Where it is instead, if both are to be kept.
    beside: OnceLock<PathBuf>,
    /// None: there was nothing that somebody could have been asked about.
    said: Mutex<Option<Box<Said>>>,
    once: OnceLock<Res>,
    open: Handed<Option<Opened>>,
    failed: AtomicBool,
}
/// What somebody has said about a file that is there already, and which one that was. Whatever stands there later is another matter.
struct Said {
    choice: Conflict,
    about: Occupant,
}
impl Out {
    fn place(&self) -> &Path {
        self.beside.get().unwrap_or(&self.path)
    }
}
struct Opened {
    /// Big files are filled through it ...
    mapping: Option<Mapping>,
    /// ... or this where that is not possible.
    in_order: Option<FrontToBack>,
    place: Place,
}
/// Where a file is until it is complete.
enum Place {
    /// Where it belongs.
    Itself(File),
    /// Beside an older one, which stays until this one can take its place: a damaged archive, a full disk or somebody who cancels must not
    /// cost a file that was good.
    Beside(NewFile),
}
impl Place {
    fn file(&self) -> &File {
        match self {
            Place::Itself(file) => file,
            Place::Beside(new) => new.file(),
        }
    }
    fn discard(self) {
        match self {
            Place::Itself(file) => file.discard(),
            Place::Beside(new) => drop(new),
        }
    }
}
struct FileTarget<'a> {
    outs: Vec<Out>,
    skipped: Mutex<Vec<Skipped>>,
    /// Contents of the Zone.Identifier stream every file gets.
    web_mark: Vec<u8>,
    list: &'a Listing,
    /// Which names are given away.
    names: Mutex<Names>,
    /// Held while somebody is asked. True as soon as the answer was that all of this is to end.
    asking: Mutex<bool>,
    /// How many files have got their places, and what is in them.
    files: AtomicU32,
    bytes: AtomicU64,
    certain: bool,
    options: &'a ExtractOptions<'a>,
    status: &'a Status,
    /// Where they lead. They come into being when nothing else is left to be done: nobody may write through one of them to another place.
    links: Mutex<Vec<(u32, Vec<u8>)>>,
    /// The files that the archive lies in, and their sizes.
    own: Vec<(PathBuf, u64)>,
    /// Complete files that wait beside older ones until all of the archive has been read, if only then it is clear that they are good.
    late: Option<Mutex<Vec<(u32, NewFile, u64)>>>,
}
/// What came of `FileTarget::make_new()`.
enum Made<T> {
    New(T),
    /// Something is there that may be replaced.
    InTheWay,
    /// Something is there that is to stay.
    Not,
}
/// No path is longer.
const LONGEST_LINK: u64 = 4096;
impl FileTarget<'_> {
    /// What can only be done when a file has its place. `size`: how much is in there.
    fn dress(&self, i: u32, size: u64) -> Res {
        let (o, item) = (&self.outs[i as usize], self.list.item(i));
        self.count(size);
        if self.options.restore_times && !self.web_mark.is_empty() {
            let _ = io::set_folder_times(o.place(), item.modified); // the mark changed it
        }
        if self.options.restore_attributes {
            io::set_attributes(o.place(), item.attributes);
        }
        Ok(())
    }
    fn count(&self, size: u64) {
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(size, Ordering::Relaxed);
    }
    fn place_late_ones(&self) -> Res {
        let Some(late) = &self.late else { return Ok(()) };
        core::mem::take(&mut *lock(late)).into_iter().try_for_each(|(i, new, size)| self.put(i, new, size))
    }
    /// A complete file takes the place of an older one. By now that may be another one than somebody has agreed to: then they are asked once more.
    fn put(&self, i: u32, new: NewFile, size: u64) -> Res {
        let o = &self.outs[i as usize];
        while self.options.on_conflict.is_some()
            && let Some(there) = io::occupant(&o.path)
            && !self.may_go(o, &there)
        {
            let done = match self.ask(i, there)? {
                Conflict::Skip | Conflict::Abort => {
                    o.failed.store(true, Ordering::Release);
                    return Ok(());
                }
                // and it is looked at again: they may have taken their time
                Conflict::Replace => match self.can_be_replaced(&o.path) {
                    Err(e) if e.code != Errc::NotFound => Err(e),
                    _ => continue,
                },
                Conflict::Rename => {
                    let place = new.put_beside(&self.web_mark, || lock(&self.names).other(&o.path, true));
                    place.map(|path| _ = o.beside.set(path))
                }
            };
            return done.map_or_else(|e| self.fail(i, e), |()| self.dress(i, size));
        }
        new.replace(&self.web_mark).map_or_else(|e| self.fail(i, e), |()| self.dress(i, size))
    }
    /// Whether somebody has said that this file may be replaced, and not only another one that was there before.
    fn may_go(&self, o: &Out, there: &Occupant) -> bool {
        lock(&o.said).as_ref().is_some_and(|said| said.choice == Conflict::Replace && said.about == *there)
    }
    /// Makes links of the files that say where these lead.
    fn make_links(&self) -> Res {
        for (i, to) in core::mem::take(&mut *lock(&self.links)) {
            let modified = Some(self.list.item(i).modified).filter(|_| self.options.restore_times);
            let path = &self.outs[i as usize].path;
            let made = match self.make_new(i, |path| io::make_link(&to, path, modified, false)) {
                Ok(Made::InTheWay) => self
                    .can_be_replaced(path)
                    .and_then(|()| io::make_link(&to, path, modified, true))
                    .map_err(Fault::from),
                made => made.map(|_| ()),
            };
            match made {
                Err(Fault::Error(e)) => self.fail(i, *e)?,
                Err(e) => return Err(e),
                Ok(()) if self.outs[i as usize].failed.load(Ordering::Acquire) => {}
                Ok(()) => self.count(to.len() as u64),
            }
        }
        Ok(())
    }
    fn open(&self, i: u32) -> Res {
        let _span = trace::span("(create file)");
        let (o, item) = (&self.outs[i as usize], self.list.item(i));
        let place = match self.place_for(i) {
            Ok(Some(place)) => place,
            Ok(None) => return Ok(()),
            Err(Fault::Error(e)) => return self.fail(i, *e),
            Err(e) => return Err(e),
        };
        if i % 16 == 0 {
            self.status.current(&item.path);
        }
        match self.ways_into(i, &place) {
            // the others wait for this
            Ok((mapping, in_order)) => *unsafe { o.open.get() } = Some(Opened { mapping, in_order, place }),
            Err(e) => {
                place.discard();
                return Err(e);
            }
        }
        Ok(())
    }
    /// How a file is filled.
    fn ways_into(&self, i: u32, place: &Place) -> Res<(Option<Mapping>, Option<FrontToBack>)> {
        let (mut mapping, mut in_order) = (None, None);
        let size = self.list.item(i).size;
        if self.certain {
            match Mapping::in_parts(place.file(), size) {
                Ok(m) => mapping = m,
                Err(e) => self.fail(i, e)?,
            }
            if mapping.is_none() && size > HASH_LEAF as u64 {
                in_order = Some(FrontToBack::new(0));
            }
        }
        Ok((mapping, in_order))
    }
    /// None if it is left out, because something is there that is to stay.
    fn place_for(&self, i: u32) -> Res<Option<Place>> {
        let path = &self.outs[i as usize].path;
        if is_link(self.list.item(i).attributes) {
            // only what says where it leads; the link itself is made in the end
            return Ok(Some(Place::Beside(NewFile::new(path)?)));
        }
        Ok(match self.make_new(i, |path| File::create(path, false))? {
            Made::New(file) => Some(Place::Itself(file)),
            Made::Not => None,
            Made::InTheWay => {
                self.can_be_replaced(path)?;
                Some(Place::Beside(NewFile::new(path)?))
            }
        })
    }
    /// Gives a file its name, in a way that fails if there is something of that name. All that was there has been asked about before any work began, but others can make files as well, and nobody has
    /// said that these may go. So whoever decides is asked again.
    fn make_new<T>(&self, i: u32, make: impl Fn(&Path) -> Result<T>) -> Res<Made<T>> {
        let o = &self.outs[i as usize];
        loop {
            let choice = lock(&o.said).as_ref().map(|said| said.choice);
            if choice == Some(Conflict::Skip) {
                // also if there is nothing any more: nobody expects this file now
                o.failed.store(true, Ordering::Release);
                return Ok(Made::Not);
            }
            let other = (choice == Some(Conflict::Rename)).then(|| lock(&self.names).other(&o.path, true));
            match make(other.as_ref().unwrap_or(&o.path)) {
                Err(e) if e.code == Errc::AlreadyExists => {}
                made => {
                    let made = made?;
                    if let Some(other) = other {
                        let _ = o.beside.set(other);
                    }
                    return Ok(Made::New(made));
                }
            }
            if choice == Some(Conflict::Rename) {
                continue; // with the next number
            }
            let there = io::occupant(&o.path).unwrap_or_default();
            if self.options.on_conflict.is_none() || self.may_go(o, &there) {
                return Ok(Made::InTheWay);
            }
            self.ask(i, there)?;
        }
    }
    /// A file that lies there already with its contents: only what else belongs to it is seen to.
    fn is_there(&self, i: u32) {
        let (item, path) = (self.list.item(i), &self.outs[i as usize].path);
        if self.options.restore_times && io::in_the_way(path).is_some_and(|(_, modified)| modified != item.modified) {
            let _ = io::set_folder_times(path, item.modified);
        }
        if self.options.restore_attributes {
            io::set_attributes(path, item.attributes);
        }
        self.files.fetch_add(1, Ordering::Relaxed);
        self.bytes.fetch_add(item.size, Ordering::Relaxed);
        self.status.files_done.fetch_add(1, Ordering::Relaxed);
        self.status.bytes_done.fetch_add(item.size, Ordering::Relaxed);
    }
    /// What is to become of a file that is there already.
    fn ask(&self, i: u32, there: Occupant) -> Res<Conflict> {
        let Some(ask) = self.options.on_conflict else { return Ok(Conflict::Replace) };
        let mut over = lock(&self.asking);
        if *over {
            return Err(Fault::Cancelled);
        }
        let (entries, path) = (&self.list.entries, &self.list.item(i).path);
        let incoming = &entries[entries.binary_search_by(|x| x.path.cmp(path)).unwrap()];
        let o = &self.outs[i as usize];
        let (destination, existing_size, existing_modified) = (&o.path, there.size, there.modified);
        let choice = ask(&ConflictInfo { destination, existing_size, existing_modified, incoming });
        *over = choice == Conflict::Abort;
        if *over {
            return Err(Fault::Cancelled);
        }
        *lock(&o.said) = Some(Box::new(Said { choice, about: there }));
        Ok(choice)
    }
    /// Whether a new file can take the place of this one.
    fn can_be_replaced(&self, path: &Path) -> Result {
        if self.is_own(path, io::can_be_replaced(path)?) {
            // whatever somebody has said about files that are there already
            let detail = "This would replace the archive itself. Extract it to another folder.";
            return Err(Error::new(Errc::Unsupported, detail, path));
        }
        Ok(())
    }
    /// Whether a file, which has so many bytes, is one that the archive lies in. It may have another name here: on Windows there are short ones.
    fn is_own(&self, path: &Path, size: u64) -> bool {
        self.own.iter().any(|(own, n)| *n == size && io::same_file(own, path))
    }
    /// The file, unless something is wrong with it.
    fn opened(&self, i: u32) -> Res<Option<&Opened>> {
        let o = &self.outs[i as usize];
        o.once.get_or_init(|| self.open(i)).clone()?;
        let there = unsafe { o.open.see() }.as_ref();
        Ok(there.filter(|_| !o.failed.load(Ordering::Acquire)))
    }
    fn fail(&self, i: u32, reason: Error) -> Res {
        if reason.code == Errc::DiskFull {
            return Err(reason.into());
        }
        let o = &self.outs[i as usize];
        if !o.failed.swap(true, Ordering::AcqRel) {
            lock(&self.skipped).push(Skipped { path: o.place().into(), reason: io::about_the_name(reason) });
        }
        Ok(())
    }
    fn write_fault(&self, i: u32) -> Res {
        self.fail(i, io::error_of(io::WRITE_FAULT, self.outs[i as usize].place()))
    }
}
impl Target for FileTarget<'_> {
    fn makes_wait(&self) -> bool {
        true
    }
    unsafe fn write(&self, i: u32, offset: u64, data: &[u8]) -> Res {
        let Some(o) = self.opened(i)? else { return Ok(()) };
        if let Some(map) = &o.mapping {
            return if map.put(offset, data) { Ok(()) } else { self.write_fault(i) };
        }
        let r = match &o.in_order {
            Some(order) => order.write(o.place.file(), offset, data, true),
            None => o.place.file().write_at(offset, data),
        };
        r.or_else(|e| self.fail(i, e))
    }
    fn direct(&self, i: u32, offset: u64) -> Res<Option<*mut u8>> {
        let map = self.opened(i)?.and_then(|o| o.mapping.as_ref());
        Ok(map.map(|m| unsafe { m.data().add(offset as usize) }))
    }
    fn let_go(&self, i: u32, part: usize) {
        if let Some(Opened { mapping: Some(map), .. }) = unsafe { self.outs[i as usize].open.see() } {
            map.let_go(part);
        }
    }
    fn close(&self, i: u32, good: bool) -> Res {
        let o = &self.outs[i as usize];
        // nobody writes to it any more
        let Some(Opened { mapping, in_order, place }) = unsafe { o.open.get() }.take() else {
            return if good { Ok(()) } else { self.fail(i, not_good(o.place())) };
        };
        drop(mapping);
        if in_order.is_some_and(|x| !x.settle()) {
            self.write_fault(i)?;
        }
        let (item, options) = (self.list.item(i), self.options);
        if !good {
            self.fail(i, not_good(o.place()))?;
        }
        if o.failed.load(Ordering::Acquire) {
            place.discard();
            return Ok(());
        }
        if is_link(item.attributes) {
            // until now it is a file
            if item.size == 0 || item.size > LONGEST_LINK {
                place.discard();
                return self.fail(i, Error::new(Errc::Corrupt, "This link leads nowhere.", o.place()));
            }
            let mut to = heap::filled(0, item.size as usize);
            let done = place.file().read_at(0, &mut to);
            place.discard();
            match done {
                Ok(_) => lock(&self.links).add((i, to)),
                Err(e) => self.fail(i, e)?,
            }
            return Ok(());
        }
        // some kinds only learn it by unpacking
        let size = if self.certain { item.size } else { place.file().size().unwrap_or(item.size) };
        let marked = !self.web_mark.is_empty();
        if options.restore_times && !marked {
            let _ = place.file().set_modified(item.modified);
        }
        match place {
            Place::Itself(file) => {
                drop(file);
                io::set_web_mark(o.place(), &self.web_mark);
            }
            Place::Beside(mut new) => {
                if let Some(late) = &self.late {
                    new.close(); // there may be more of them than files can be open
                    lock(late).add((i, new, size));
                    return Ok(());
                }
                return self.put(i, new, size);
            }
        }
        self.dress(i, size)
    }
    fn refuse(&self, i: u32, why: Error) -> Res {
        let r = self.fail(i, why);
        if let Some(Opened { mapping, place, .. }) = unsafe { self.outs[i as usize].open.get() }.take() {
            drop(mapping);
            place.discard();
        }
        r
    }
    fn again(&self, i: u32) -> Res {
        if let Some(x) = unsafe { self.outs[i as usize].open.get() } {
            // what was let go of is not mapped any more, and what waits for its turn lies in memory that is gone
            (x.mapping, x.in_order) = (None, None);
            (x.mapping, x.in_order) = self.ways_into(i, &x.place)?;
        }
        Ok(())
    }
    fn keeps_a_list(&self) -> bool {
        true
    }
}
pub fn not_good(path: &Path) -> Error {
    Error::new(Errc::Corrupt, "A checksum does not agree.", path)
}
/// What is open by now was not finished: an error or a cancellation came between. Nothing half-written stays behind.
impl Drop for FileTarget<'_> {
    fn drop(&mut self) {
        for o in &mut self.outs {
            if let Some(Opened { mapping, place, .. }) = unsafe { o.open.get() }.take() {
                drop(mapping);
                place.discard();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn testing_with_one_worker() {
        struct Count;
        impl Kind for Count {
            fn decode(&self, _: &Listing, r: Request) -> Res {
                assert_eq!(r.job.pool.size(), 1);
                Ok(())
            }
            fn sizes_are_certain(&self) -> bool {
                true
            }
        }
        let list = Listing::new(PathBuf::new(), Vec::new(), ArchiveInfo::default());
        let a = Contents { list, kind: Count };
        a.test_with_threads(1, None, &StopToken::new()).unwrap();
    }

    #[test]
    fn everybody_gets_a_name() {
        let (mut n, at) = (Names::default(), |name: &str| Path::new("x").join(name));
        n.add_folder(&at("A"));
        let all = ["b.txt", "B.TXT", "b (2).txt", "a", "b.txt"];
        let got: Vec<PathBuf> = all.iter().map(|p| n.add_file(at(p))).collect();
        let expected = if io::CASE_MATTERS {
            ["b.txt", "B.TXT", "b (2).txt", "a", "b (3).txt"]
        } else {
            ["b.txt", "B (2).TXT", "b (2) (2).txt", "a (2)", "b (3).txt"]
        };
        assert_eq!(got, expected.map(at));
    }
}
