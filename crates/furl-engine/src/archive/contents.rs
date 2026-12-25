//! What archives of all kinds have in common once it is known what is in them: choosing files, names that Windows takes,
//! files that are in the way, folders, times and marks. How the contents are decoded is up to each kind.
use core::sync::atomic::{AtomicBool, Ordering};
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_WRITE_FAULT, GetLastError};
use windows_sys::Win32::Storage::FileSystem::*;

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
        };
        target.outs = heap::gather(list.items.iter().map(|_| Out::default()));
        let mut prefix = options.strip_prefix.clone();
        if !prefix.is_empty() && !prefix.ends_with('/') {
            prefix.push('/');
        }
        let mut folders = BTreeSet::from([destination.to_path_buf()]);
        let mut folder_items: Vec<(PathBuf, u32)> = Vec::new();
        let mut files: Vec<u32> = Vec::new();
        let mut entry_of: HashMap<u32, u32> = HashMap::new();
        for e in self.choose(which)? {
            let i = list.order[e as usize];
            entry_of.make_room();
            entry_of.insert(i, e);
            let item = list.item(i);
            let Some(name) = item.path.strip_prefix(&prefix) else { continue };
            let p = local_path(destination, name);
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

        for p in &folders {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            if let Err(e) = make_folder(p, p == destination) {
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
                && let Some((size, modified)) = io::size_and_time(path)
            {
                let item = list.item(i);
                let entry = entry_of[&i] as usize;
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
        if options.restore_times {
            for (path, i) in folder_items.iter().rev() {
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
        let (list, info) = (&self.list, &self.list.info);
        status.bytes_total.store(info.bytes_unpacked, Ordering::Relaxed);
        status.files_total.store(info.files, Ordering::Relaxed);
        let pool = Pool::new(thread_count(0))?;
        let items = heap::gather(0..list.items.len() as u32);
        let job = Job { pool: &pool, stop, bytes_done: &status.bytes_done };
        self.kind.decode(list, Request { items, target: &Nowhere, job, status, limit: None })?;
        Ok(Stats {
            files: info.files,
            folders: info.folders,
            bytes_in: info.bytes_unpacked,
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

fn make_folder(p: &Path, is_root: bool) -> Result {
    let name = io::native(p);
    let check_existing = || {
        let attrs = unsafe { GetFileAttributesW(name.as_ptr()) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            return Err(io::last_error(p));
        }
        if attrs & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(Error::new(Errc::InvalidArgument, "A file lies where a folder should be.", p));
        }
        if !is_root && attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(Error::new(Errc::InvalidArgument, "Will not follow a link or junction.", p));
        }
        Ok(())
    };
    let created = unsafe { CreateDirectoryW(name.as_ptr(), core::ptr::null()) != 0 };
    if created {
        return Ok(());
    }
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        return check_existing();
    }
    // perhaps those above it are missing
    let e = io::last_error(p);
    match p.parent() {
        Some(above) if e.code == Errc::NotFound && !above.as_os_str().is_empty() && above != p => {
            make_folder(above, is_root).map_err(|above| Error { path: p.to_path_buf(), ..above })?;
            if unsafe { CreateDirectoryW(name.as_ptr(), core::ptr::null()) != 0 } {
                Ok(())
            } else if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
                check_existing()
            } else {
                Err(io::last_error(p))
            }
        }
        _ => Err(e),
    }
}

/// Names Windows cannot handle well get an underscore.
fn safe_name(part: &str) -> String {
    let mut s = part.to_string();
    if s.ends_with(['.', ' ']) {
        s.pop();
        s.push('_');
    }
    let stem = s.split('.').next().unwrap_or("").trim_end_matches(' '); // "nul .txt" is a device as well
    let up = stem.to_ascii_uppercase();
    let numbered = |x: &str| {
        // the raised digits 1, 2 and 3 count as well
        matches!(x, "\u{b9}" | "\u{b2}" | "\u{b3}") || (x.len() == 1 && matches!(x.as_bytes()[0], b'1'..=b'9'))
    };
    let device = matches!(&up[..], "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || up.strip_prefix("COM").or(up.strip_prefix("LPT")).is_some_and(numbered);
    if device {
        s.insert(stem.len(), '_');
    }
    s
}
fn local_path(base: &Path, name: &str) -> PathBuf {
    let mut p = base.to_path_buf();
    p.extend(name.split('/').map(safe_name));
    p
}

/// The files and folders that extracting makes. Names that differ in the archive can be the same on the disk, like "a."
/// and "a_", and what gets another name because it is in the way must not be in the way of others.
#[derive(Default)]
struct Names(HashMap<String, u32>); // in lower case, with the number to try next
impl Names {
    fn key(p: &Path) -> String {
        io::lower(&p.to_string_lossy())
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
            if !(look_at_disk && io::size_and_time(&q).is_some()) && self.take(&q) {
                return q;
            }
        }
    }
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
}
impl FileTarget<'_> {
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
        self.fail(i, io::error_of(ERROR_WRITE_FAULT, &self.outs[i as usize].path))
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
        let marked = !self.web_mark.is_empty();
        if options.restore_times && !marked {
            let _ = file.set_modified(item.modified);
        }
        drop(file);
        io::set_web_mark(&o.path, &self.web_mark);
        if options.restore_times && marked {
            let _ = io::set_folder_times(&o.path, item.modified); // the mark changed it
        }
        const KEEP: u32 = FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM;
        if options.restore_attributes && item.attributes & KEEP != 0 {
            let kept = item.attributes & (KEEP | FILE_ATTRIBUTE_ARCHIVE);
            unsafe { SetFileAttributesW(io::native(&o.path).as_ptr(), kept) };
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
    fn names_that_windows_takes() {
        for (name, safe) in [
            ("a.txt", "a.txt"),
            ("a. ..", "a. ._"),
            ("nul", "nul_"),
            ("NUL.txt", "NUL_.txt"),
            ("nul .txt", "nul_ .txt"),
            ("com1", "com1_"),
            ("com0", "com0"),
            ("Com\u{b9}.a", "Com\u{b9}_.a"),
            ("lpt", "lpt"),
            ("conout$", "conout$_"),
            ("console", "console"),
            ("...", ".._"),
        ] {
            assert_eq!(safe_name(name), safe, "{name}");
        }
        assert_eq!(local_path(Path::new("C:\\x"), "a/con/b."), Path::new("C:\\x\\a\\con_\\b_"));
    }

    #[test]
    fn everybody_gets_a_name() {
        let mut n = Names::default();
        n.add_folder(Path::new("C:\\x\\A"));
        let all = ["C:\\x\\b.txt", "C:\\x\\B.TXT", "C:\\x\\b (2).txt", "C:\\x\\a", "C:\\x\\b.txt"];
        let got: Vec<PathBuf> = all.iter().map(|p| n.add_file(p.into())).collect();
        let expected = ["C:\\x\\b.txt", "C:\\x\\B (2).TXT", "C:\\x\\b (2) (2).txt", "C:\\x\\a (2)", "C:\\x\\b (3).txt"];
        assert_eq!(got, expected.map(PathBuf::from));
    }
}
