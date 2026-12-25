//! What archives of all kinds have in common once it is known what is in them: choosing files, names that the disk takes,
//! files that are in the way, folders, links, times and marks. How the contents are decoded is up to each kind.
use core::sync::atomic::{AtomicBool, Ordering};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use super::attributes::is_link;
use super::group::Job;
use super::index::Item;
use super::io::{self, File, FrontToBack, Mapping};
use super::progress::{Status, reporting};
use crate::base::hash::HASH_LEAF;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, attempt, lock};
use crate::base::{Fault, Handed, Res, topology, trace};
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
    /// Whether it tells its owner which items were refused or not good. If not, the first one is an error.
    fn keeps_a_list(&self) -> bool {
        false
    }
    /// Whether the archive itself is of interest, and not only the files in it.
    fn is_a_test(&self) -> bool {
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
    /// The files that a test looks at, if there are others than those in the list. An error if it is clear without looking that something
    /// is missing.
    fn all_there_is(&self) -> Res<Option<Vec<Item>>> {
        Ok(None)
    }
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
        let status = Status::new(Phase::Extracting);
        let work = || attempt(|| self.extract_files(which, destination, options, &status, stop));
        reporting(&status, progress, work).map_err(|e| e.into_error(&self.list.path))
    }
    fn test(&self, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats> {
        let status = Status::new(Phase::Testing);
        let work = || attempt(|| self.test_files(&status, stop));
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
        for &e in which {
            *on.get_mut(e as usize).ok_or(Errc::InvalidArgument)? = true;
            if entries[e as usize].is_folder() {
                // entries are sorted by path, but "a b" sorts between "a" and "a/c"
                let below = format!("{}/", entries[e as usize].path);
                let first = entries.partition_point(|x| x.path < below);
                for (x, on) in entries[first..].iter().zip(&mut on[first..]) {
                    if !x.path.starts_with(&below) {
                        break;
                    }
                    *on = true;
                }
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
            items: &list.items,
            certain: self.kind.sizes_are_certain(),
            options,
            status,
            links: Mutex::new(Vec::new()),
        };
        target.outs = heap::gather(list.items.iter().map(|_| Out::default()));
        let mut prefix = options.strip_prefix.clone();
        if !prefix.is_empty() && !prefix.ends_with('/') {
            prefix.push('/');
        }
        let mut folders = BTreeSet::from([destination.to_path_buf()]);
        let mut folder_items: Vec<(PathBuf, u32)> = Vec::new();
        let mut files: Vec<u32> = Vec::new();
        for e in self.choose(which)? {
            let i = list.order[e as usize];
            let item = list.item(i);
            let Some(name) = item.path.strip_prefix(&prefix) else { continue };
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
                stats.bytes_in += item.size;
            }
        }
        status.bytes_total.store(stats.bytes_in, Ordering::Relaxed);
        status.files_total.store(files.len() as u32, Ordering::Relaxed);
        let mut names = Names::default();
        for p in &folders {
            names.add_folder(p);
        }
        for &i in &files {
            let path = &mut target.outs[i as usize].path;
            *path = names.add_file(core::mem::take(path));
        }

        let mut ways = Ways::default();
        for p in &folders {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            let made = if ways.stay_below(destination, p) { io::make_folder(p) } else { Err(leads_away(p)) };
            if let Err(e) = made {
                if p == destination || e.code == Errc::DiskFull {
                    return Err(e.into());
                }
                // a name that the disk does not take must not keep the others from being extracted
                stats.skipped.push(Skipped { path: p.clone(), reason: e });
            }
        }

        // files that are in the way
        let mut todo: Vec<u32> = Vec::new();
        for &i in &files {
            let path = &mut target.outs[i as usize].path;
            if let Some(ask) = options.on_conflict
                && let Some((size, modified)) = io::in_the_way(path)
            {
                let item = list.item(i);
                let entry = list.entries.binary_search_by(|x| x.path.cmp(&item.path)).unwrap();
                match ask(&ConflictInfo {
                    destination: path,
                    existing_size: size,
                    existing_modified: modified,
                    incoming: &list.entries[entry],
                }) {
                    Conflict::Abort => return Err(Fault::Cancelled),
                    Conflict::Skip => {
                        status.files_done.fetch_add(1, Ordering::Relaxed);
                        status.bytes_done.fetch_add(item.size, Ordering::Relaxed);
                        continue;
                    }
                    Conflict::Rename => *path = names.other(path, true),
                    Conflict::Replace => {}
                }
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
        let pool = Pool::new(thread_count(options.threads))?;
        // empty files have no content that would bring them into being
        let empty: Vec<u32> = heap::gather(todo.iter().copied().filter(|&i| !self.kind.has_content(list, i)));
        let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };
        pool.each(empty.len(), Priority::Normal, |k| {
            job.check()?;
            target.opened(empty[k])?;
            target.close(empty[k], true)?;
            status.files_done.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })?;
        stats.files = todo.len() as u32;
        self.kind.decode(list, Request { items: todo, target: &target, job, status, limit: None })?;
        target.make_links()?;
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
        stats.seconds = status.seconds();
        Ok(stats)
    }

    fn test_files(&self, status: &Status, stop: &StopToken) -> Res<Stats> {
        struct Nowhere;
        impl Target for Nowhere {
            unsafe fn write(&self, _: u32, _: u64, _: &[u8]) -> Res {
                Ok(())
            }
            fn close(&self, _: u32, _: bool) -> Res {
                Ok(())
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
        let pool = Pool::new(thread_count(0))?;
        let items = heap::gather(0..list.items.len() as u32);
        let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };
        self.kind.decode(list, Request { items, target: &Nowhere, job, status, limit: None })?;
        Ok(Stats {
            files,
            folders: info.folders,
            bytes_in: bytes,
            bytes_packed: info.bytes_packed,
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
        let status = Status::new(Phase::Extracting);
        let (pool, stop) = (Pool::new(thread_count(0))?, StopToken::new());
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
fn leads_away(path: &Path) -> Error {
    Error::new(Errc::Unsupported, "A link that is there already leads to another place.", path)
}

#[derive(Default)]
struct Out {
    path: PathBuf,
    once: OnceLock<Res>,
    open: Handed<Option<Opened>>,
    failed: AtomicBool,
}
struct Opened {
    /// Big files are filled through it ...
    mapping: Option<Mapping>,
    /// ... or this where that is not possible.
    in_order: Option<FrontToBack>,
    file: File,
}
struct FileTarget<'a> {
    outs: Vec<Out>,
    skipped: Mutex<Vec<Skipped>>,
    /// Contents of the Zone.Identifier stream every file gets.
    web_mark: Vec<u8>,
    items: &'a [Item],
    certain: bool,
    options: &'a ExtractOptions<'a>,
    status: &'a Status,
    /// Where they lead. They come into being when nothing else is left to be done: nobody may write through one of them to another place.
    links: Mutex<Vec<(u32, Vec<u8>)>>,
}
/// No path is longer.
const LONGEST_LINK: u64 = 4096;
impl FileTarget<'_> {
    /// Makes links of the files that say where these lead.
    fn make_links(&self) -> Res {
        for (i, to) in core::mem::take(&mut *lock(&self.links)) {
            let modified = Some(self.items[i as usize].modified).filter(|_| self.options.restore_times);
            if let Err(e) = io::make_link(&to, &self.outs[i as usize].path, modified) {
                self.fail(i, e)?;
            }
        }
        Ok(())
    }
    fn open(&self, i: u32) -> Res {
        let _span = trace::span("(create file)");
        let (o, item) = (&self.outs[i as usize], &self.items[i as usize]);
        let file = match File::create(&o.path, true) {
            Ok(file) => file,
            Err(e) => return self.fail(i, e),
        };
        if i % 16 == 0 {
            self.status.current(&item.path);
        }
        let (mut mapping, mut in_order) = (None, None);
        if self.certain {
            match Mapping::in_parts(&file, item.size) {
                Ok(m) => mapping = m,
                Err(e) => {
                    if let Err(e) = self.fail(i, e) {
                        file.discard();
                        return Err(e);
                    }
                }
            }
            if mapping.is_none() && item.size > HASH_LEAF as u64 {
                in_order = Some(FrontToBack::new(0));
            }
        }
        // the others wait for this
        *unsafe { o.open.get() } = Some(Opened { mapping, in_order, file });
        Ok(())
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
            lock(&self.skipped).push(Skipped { path: o.path.clone(), reason });
        }
        Ok(())
    }
    fn write_fault(&self, i: u32) -> Res {
        self.fail(i, io::error_of(io::WRITE_FAULT, &self.outs[i as usize].path))
    }
}
impl Target for FileTarget<'_> {
    unsafe fn write(&self, i: u32, offset: u64, data: &[u8]) -> Res {
        let Some(o) = self.opened(i)? else { return Ok(()) };
        if let Some(map) = &o.mapping {
            return if map.put(offset, data) { Ok(()) } else { self.write_fault(i) };
        }
        let r = match &o.in_order {
            Some(order) => order.write(&o.file, offset, data, true),
            None => o.file.write_at(offset, data),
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
        let Some(Opened { mapping, in_order, file }) = unsafe { o.open.get() }.take() else {
            return if good { Ok(()) } else { self.fail(i, not_good(&o.path)) };
        };
        drop(mapping);
        if in_order.is_some_and(|x| !x.settle()) {
            self.write_fault(i)?;
        }
        let (item, options) = (&self.items[i as usize], self.options);
        if !good {
            self.fail(i, not_good(&o.path))?;
        }
        if o.failed.load(Ordering::Acquire) {
            file.discard();
            return Ok(());
        }
        if is_link(item.attributes) {
            // until now it is a file
            if item.size == 0 || item.size > LONGEST_LINK {
                file.discard();
                return self.fail(i, Error::new(Errc::Corrupt, "This link leads nowhere.", &o.path));
            }
            let mut to = heap::filled(0, item.size as usize);
            let done = file.read_at(0, &mut to);
            file.discard();
            match done {
                Ok(_) => lock(&self.links).add((i, to)),
                Err(e) => self.fail(i, e)?,
            }
            return Ok(());
        }
        let marked = !self.web_mark.is_empty();
        if options.restore_times && !marked {
            let _ = file.set_modified(item.modified);
        }
        drop(file);
        io::set_web_mark(&o.path, &self.web_mark);
        if options.restore_times && marked {
            let _ = io::set_folder_times(&o.path, item.modified); // the mark changed it
        }
        if options.restore_attributes {
            io::set_attributes(&o.path, item.attributes);
        }
        Ok(())
    }
    fn refuse(&self, i: u32, why: Error) -> Res {
        let r = self.fail(i, why);
        if let Some(Opened { mapping, file, .. }) = unsafe { self.outs[i as usize].open.get() }.take() {
            drop(mapping);
            file.discard();
        }
        r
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
            if let Some(Opened { mapping, file, .. }) = unsafe { o.open.get() }.take() {
                drop(mapping);
                file.discard();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
