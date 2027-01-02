//! Archives and images of drives that lie in an archive: "backup.furl/C.vhdx" is a path like any other. Such an image can be as large as the drive, so it is opened where it lies, and nothing of it goes to the disk.
//!
//! One file of an archive becomes something that can be read at any place (`MadeUp`), and gets a path of its own (`io::mount`). From then on everybody can open it who can open a file.
use core::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::attributes::is_link;
use super::container::Container;
use super::contents::{Memory, Request, Target, thread_count};
use super::crypto::random;
use super::group::Job;
use super::index::Item;
use super::io::{self, File, MadeUp};
use super::ledger::VERSIONS;
use super::progress::Status;
use super::read::decode_items;
use super::same::Same;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{Pool, attempt, lock};
use crate::base::{Fault, Res, memory};
use crate::*;

/// So much is restored at least, whatever somebody wants, and twice as much every time that he goes on where he has been, up to the second number.
const PART: u64 = 1 << 20;
const LARGEST_PART: u64 = 64 << 20;
/// So much of what has been restored is kept at most, if there is a lot of memory.
const MOST_KEPT: u64 = 1 << 30;

/// A stretch of the file.
struct Part {
    from: u64,
    data: Vec<u8>,
}
impl Part {
    fn end(&self) -> u64 {
        self.from + self.data.len() as u64
    }
}
/// A file in an archive of Furl's own kind, to be read at any place.
pub struct Inside {
    c: Container,
    item: Item,
    pool: Pool,
    /// What has been read last. The one that nobody has wanted for longest comes first.
    parts: Mutex<Vec<Arc<Part>>>,
    /// So much is kept at most. Tests make it less.
    pub room: u64,
    /// Stretches that cannot be restored as a whole, because something in there is damaged in the archive around it.
    damaged: Mutex<Vec<Range<u64>>>,
    /// What somebody is going to ask for, see `fetch`. Sorted.
    early: Mutex<Vec<Arc<Part>>>,
}
/// Each item has a memory of its own.
struct Memories(Vec<Memory>);
impl Target for Memories {
    unsafe fn write(&self, item: u32, offset: u64, data: &[u8]) -> Res {
        self.0[item as usize].write(0, offset, data)
    }
    fn close(&self, _: u32, _: bool) -> Res {
        Ok(())
    }
}
impl Inside {
    /// None if there is no file of that name in this archive. `version`: if it keeps several.
    pub fn open(
        archive: &Path, name: &str, password: &str, version: Option<u32>, stop: &StopToken,
    ) -> Res<Option<Self>> {
        let c = Container::of(File::open(archive)?, password, version, Some(&VERSIONS), stop)?;
        let files = || c.index.items.iter().filter(|x| !x.folder && !is_link(x.attributes));
        let key = io::key_of(name);
        let item = files().find(|x| x.path == name).or_else(|| files().find(|x| io::key_of(&x.path) == key)).cloned();
        let Some(item) = item else { return Ok(None) };
        let (pool, room) = (Pool::new(thread_count(0))?, (memory::available() / 8).min(MOST_KEPT));
        Ok(Some(Self {
            c,
            item,
            pool,
            parts: Mutex::default(),
            room,
            damaged: Mutex::default(),
            early: Mutex::default(),
        }))
    }
    /// No part of a file has a checksum of its own, but every block of the archive has one.
    fn restore(&self, from: u64, size: u64) -> Res<Arc<Part>> {
        let (memory, stop) = (Memory::new(size as usize), io::asked_by().without_pauses());
        let status = Status::new(Phase::Extracting, &stop);
        let job = Job { pool: &self.pool, stop: &stop, bytes_done: &status.bytes_done };
        let part = Item { start: self.item.start + from, size, ..Default::default() };
        let request = Request { items: vec![0], target: &memory, job, status: &status, limit: Some(size) };
        decode_items(&self.c, &[part], self.c.index.level >= Level::Maximum, request)?;
        Ok(Arc::new(Part { from, data: memory.take() }))
    }
    /// The part in which this place lies. If something is damaged there, only so much as is `wanted` from this place on: all the rest may be good.
    fn part_at(&self, at: u64, wanted: u64) -> Res<Arc<Part>> {
        let mut parts = lock(&self.parts);
        if let Some(i) = parts.iter().position(|p| (p.from..p.end()).contains(&at)) {
            let part = parts.remove(i);
            parts.push(part.clone());
            return Ok(part);
        }
        // All of them begin and end at multiples of `PART`, and at the end of the file. So no two have the same in them.
        let from = at / PART * PART;
        let most = (self.room / 2 / PART * PART).clamp(PART, LARGEST_PART);
        let size = parts.iter().find(|p| p.end() == at).map_or(PART, |p| 2 * p.data.len() as u64).min(most);
        let behind = parts.iter().map(|p| p.from).filter(|x| *x > at).min().unwrap_or(self.item.size);
        // if something is damaged in all of it, the first bit may still be good
        for size in [size, PART].map(|size| size.min(behind - from)) {
            let is_in_there = |x: &Range<u64>| from <= x.start && x.end <= from + size;
            if lock(&self.damaged).iter().any(is_in_there) {
                continue;
            }
            match self.restore(from, size) {
                Err(e) if e.is_damage() => lock(&self.damaged).add(from..from + size),
                part => {
                    let part = part?;
                    parts.push(part.clone());
                    while parts.len() > 1 && size_of(&parts) > self.room {
                        parts.remove(0);
                    }
                    return Ok(part);
                }
            }
        }
        self.restore(at, wanted)
    }
    /// Gets stretches from all over the file at once, each from where it begins and with its size. One after the other, each of them would take the time of a whole block of the archive, and only few threads would have anything to do. They stay until `forget_early`.
    /// Nothing happens if that is too much, or if something in there is damaged: then it goes the usual way, which finds out what is still good.
    pub fn fetch(&self, mut wanted: Vec<(u64, u64)>, stop: &StopToken) -> Res {
        /// What lies so near to each other comes together.
        const NEAR: u64 = 64 << 10;
        wanted.retain(|x| x.1 != 0 && x.0.checked_add(x.1).is_some_and(|end| end <= self.item.size));
        wanted.sort_unstable();
        let mut all: Vec<Range<u64>> = Vec::new();
        for (from, size) in wanted {
            match all.last_mut() {
                Some(x) if from <= x.end + NEAR => x.end = x.end.max(from + size),
                _ => all.add(from..from + size),
            }
        }
        let sum: u64 = all.iter().map(|x| x.end - x.start).sum();
        if sum == 0 || sum > self.room / 2 {
            return Ok(());
        }
        let size = |x: &Range<u64>| x.end - x.start;
        let item = |x: &Range<u64>| Item { start: self.item.start + x.start, size: size(x), ..Default::default() };
        let items: Vec<Item> = heap::gather(all.iter().map(item));
        let memories = Memories(heap::gather(all.iter().map(|x| Memory::new(size(x) as usize))));
        let status = Status::new(Phase::Extracting, stop);
        let job = Job { pool: &self.pool, stop, bytes_done: &status.bytes_done };
        let which = heap::gather(0..items.len() as u32);
        let limit = all.iter().map(size).max();
        let request = Request { items: which, target: &memories, job, status: &status, limit };
        // this thread remembers `stop` until the end of it, and not for whatever it does next
        match attempt(|| decode_items(&self.c, &items, self.c.index.level >= Level::Maximum, request)) {
            Err(e) if e.is_damage() => return Ok(()),
            r => r?,
        }
        let mut early = lock(&self.early);
        early.add_each(all.iter().zip(memories.0).map(|(x, m)| Arc::new(Part { from: x.start, data: m.take() })));
        early.sort_unstable_by_key(|x| x.from);
        Ok(())
    }
    pub fn forget_early(&self) {
        lock(&self.early).clear();
    }
    /// What `fetch` has from this place on.
    fn early_at(&self, at: u64) -> Option<Arc<Part>> {
        let early = lock(&self.early);
        // the last one that begins in front of it may not be the only one that has it, but another one is only worth some time
        early[..early.partition_point(|x| x.from <= at)].last().filter(|x| at < x.end()).cloned()
    }
    /// So much is kept at the moment.
    pub fn kept(&self) -> u64 {
        size_of(&lock(&self.parts))
    }
}
fn size_of(parts: &[Arc<Part>]) -> u64 {
    parts.iter().map(|p| p.data.len() as u64).sum()
}
impl MadeUp for Inside {
    fn size(&self) -> u64 {
        self.item.size
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let size = self.item.size.saturating_sub(offset).min(to.len() as u64) as usize;
        let mut done = 0;
        while done < size {
            let (at, rest) = (offset + done as u64, &mut to[done..size]);
            if let Some(part) = self.early_at(at) {
                let there = &part.data[(at - part.from) as usize..];
                let n = there.len().min(rest.len());
                rest[..n].copy_from_slice(&there[..n]);
                done += n;
                continue;
            }
            let part = attempt(|| self.part_at(at, rest.len() as u64)).map_err(|e| {
                let (is_damage, e) = (e.is_damage(), e.into_error(self.c.file.path()));
                // like a place that a disk does not read: everything else can still be had
                if is_damage { Error { code: Errc::Io, os_code: io::DAMAGED, ..e } } else { e }
            })?;
            let there = &part.data[(at - part.from) as usize..];
            let n = there.len().min(rest.len());
            rest[..n].copy_from_slice(&there[..n]);
            done += n;
        }
        Ok(size)
    }
    fn is_still(&self) -> bool {
        true
    }
    fn web_mark(&self) -> Vec<u8> {
        io::web_mark(self.c.file.path())
    }
    fn lies_in(&self) -> Option<&Path> {
        Some(self.c.file.path())
    }
}

/// As long as this is there, the path leads to that file.
struct Mount(PathBuf);
impl Drop for Mount {
    fn drop(&mut self) {
        io::unmount(&self.0);
    }
}
/// An archive in another one.
struct Within {
    /// Goes before the path that it was opened with.
    archive: Box<dyn Archive>,
    mount: Mount,
    file: Arc<Inside>,
    /// What people call it.
    path: PathBuf,
    info: ArchiveInfo,
}
/// What people hear of an error: nobody knows the path that the file has meanwhile, `mount`, but only `path`. And if the archive around it is damaged, that is no fault of the disk.
fn as_told(e: Error, mount: &Path, path: &Path) -> Error {
    match e {
        e if e.os_code == io::DAMAGED => Error { code: Errc::Corrupt, os_code: 0, ..e },
        e if e.path == mount => Error { path: path.into(), ..e },
        // another part of it, which lies beside it there or nowhere
        e if e.code == Errc::NotFound && e.path.parent() == mount.parent() => {
            let name = e.path.file_name().unwrap_or_default().to_string_lossy();
            let detail = format!("This file needs \"{name}\" as well. Extract both of them first.");
            Error::new(Errc::Unsupported, detail, path)
        }
        e => e,
    }
}
impl Within {
    fn told(&self, r: Result<Stats>) -> Result<Stats> {
        let its = |e| as_told(e, &self.mount.0, &self.path);
        let mut stats = r.map_err(its)?;
        stats.disk_fails &= lock(&self.file.damaged).is_empty();
        for s in &mut stats.skipped {
            s.reason = its(core::mem::take(&mut s.reason));
            if s.path == self.mount.0 {
                s.path.clone_from(&self.path);
            }
        }
        Ok(stats)
    }
}
impl Archive for Within {
    fn path(&self) -> &Path {
        &self.path
    }
    fn info(&self) -> &ArchiveInfo {
        &self.info
    }
    fn entries(&self) -> &[Entry] {
        self.archive.entries()
    }
    fn extract(
        &self, which: &[u32], destination: &Path, options: &ExtractOptions<'_>, progress: Option<ProgressFn<'_>>,
        stop: &StopToken,
    ) -> Result<Stats> {
        self.told(self.archive.extract(which, destination, options, progress, stop))
    }
    fn test_with_threads(&self, threads: u32, progress: Option<ProgressFn<'_>>, stop: &StopToken) -> Result<Stats> {
        self.told(self.archive.test_with_threads(threads, progress, stop))
    }
    fn read(&self, entry: u32, limit: u64) -> Result<Vec<u8>> {
        self.archive.read(entry, limit).map_err(|e| as_told(e, &self.mount.0, &self.path))
    }
    fn same(&self, files: &[&Entry], stop: &StopToken) -> Result<Same> {
        self.archive.same(files, stop)
    }
}

/// The archive that a path leads into, and what the path says behind it. None if there is none on the way.
fn split(path: &Path) -> Option<(&Path, String)> {
    let around = path.ancestors().skip(1).find(|x| io::is_elsewhere(x) || x.exists())?;
    let rest = path.strip_prefix(around).ok()?;
    (io::is_elsewhere(around) || around.is_file()).then(|| (around, io::pattern_for(rest.as_os_str())))
}
/// What people hear who wanted to change an archive: one that lies in another one can be opened under its name, but nobody finds a file there.
pub fn as_heard(e: Error, archive: &Path) -> Error {
    if e.code != Errc::NotFound || split(archive).is_none_or(|(around, _)| format_of(around) != Some(Format::Furl)) {
        return e;
    }
    let what = "This archive is in another archive, where Furl can only read it. Extract it first to change it.";
    Error::new(Errc::Unsupported, what, archive)
}
/// A file that lies in an archive, to be read at any place. None if there is a file with this path on the disk, or if the path does not lead into an archive. `version`: that of the archive, if it keeps several.
pub fn file_at(path: &Path, password: &str, version: Option<u32>, stop: &StopToken) -> Res<Option<Arc<dyn MadeUp>>> {
    if path.exists() {
        return Ok(None);
    }
    let Some((around, name)) = split(path) else { return Ok(None) };
    match Inside::open(around, &name, password, version, stop)? {
        Some(file) => Ok(Some(Arc::new(file))),
        None => Err(Error::new(Errc::NotFound, "", path).into()),
    }
}
/// Opens an archive, also if it lies in another one. `version`: that of the archive around it, if there is one. `open`: opens a file, whatever kind of archive that is.
pub fn open_there(
    path: &Path, password: &str, version: Option<u32>, stop: &StopToken,
    open: &dyn Fn(&Path, Option<u32>) -> Res<Box<dyn Archive>>,
) -> Res<Box<dyn Archive>> {
    let nothing = match open(path, version) {
        Err(Fault::Error(e)) if e.code == Errc::NotFound => e,
        done => return done,
    };
    let Some((around, name)) = split(path) else { return Err(Fault::Error(nothing)) };
    let file = Inside::open(around, &name, password, version, stop).map_err(|e| match e {
        Fault::Error(e) if e.code == Errc::NotAnArchive => {
            let detail = "Furl can only look into files that are in a .furl archive. Extract this one first.";
            Error::new(Errc::Unsupported, detail, path).into()
        }
        e => e,
    })?;
    let file = Arc::new(file.ok_or(Fault::Error(nothing))?);
    // Two versions of the same file can be open at the same time, so each has a path of its own. Nobody else may come upon it: the archive could have a file of that name, and whoever asks for that
    // would get this one instead. Messages only say the end of it.
    let mut number = [0; 16];
    random(&mut number)?;
    let hidden = format!("|{:032x}|", u128::from_le_bytes(number));
    let mount = Mount(around.join(hidden).join(path.file_name().unwrap_or_default()));
    // Whoever opens the image of a disk reads the table of all files, and then something small for some of them, one after the other.
    let fetched = attempt(|| crate::image::fetch_lists(&file, path, stop));
    if matches!(fetched, Err(Fault::Cancelled)) {
        return Err(Fault::Cancelled);
    }
    io::mount(&mount.0, file.clone());
    let archive = open(&mount.0, None).map_err(|e| match e {
        Fault::Error(e) => as_told(*e, &mount.0, path).into(),
        e => e,
    })?;
    file.forget_early();
    let info = ArchiveInfo { can_change: false, ..archive.info().clone() };
    Ok(Box::new(Within { archive, mount, file, path: path.to_path_buf(), info }))
}
