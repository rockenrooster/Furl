//! Files and folders: positional reads and writes from many threads, files as memory, names and times. What is special about a system is in a
//! folder of its own, with the same functions for all of them.
mod elsewhere;
#[cfg(target_os = "linux")]
mod linux;
mod names;
mod refused;
mod scan;
#[cfg(windows)]
mod windows;

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

#[cfg(target_os = "linux")]
use linux as system;
#[cfg(windows)]
use windows as system;

pub use elsewhere::{
    Around, How, ask_for, asked_by, is_elsewhere, lies_in, mount, pretend_elsewhere, server_of, unmount,
};
pub use names::{lower, lower_wide, numbered, wildcard_match};
pub use refused::{
    BadDisk, NOTHING, Refused, cannot_be_changed, is_about_refused, nothing_was_changed, pretend_bad, repair,
};
pub use scan::{
    Agreed, Copies, Entered, Found, Lead, Links, Missed, Outward, Places, Scanned, Way, drive_with, is_excluded,
    name_of, of_a_link, refresh, refresh_if_quick, scan, source_of,
};
pub use system::*;

use crate::base::Sent;
use crate::base::hash::hash_leaf;
use crate::base::heap;
use crate::base::pool::{lock, wait};
use crate::{Errc, Error, Result, numbered_archive};

/// What can be read at any place: a file, or several that have been cut from one.
pub trait Readable {
    fn size(&self) -> Result<u64>;
    /// Returns fewer bytes only at the end.
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize>;
}
impl Readable for File {
    fn size(&self) -> Result<u64> {
        self.size()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.read_at(offset, to)
    }
}

/// `os_code`: as the system counts them.
pub fn error_of(os_code: u32, path: &Path) -> Error {
    Error { code: classify(os_code), path: path.to_path_buf(), os_code, ..Default::default() }
}

/// The system says that something was not found if the disk does not take its name, or that of a folder on the way there.
pub fn about_the_name(e: Error) -> Error {
    let is_too_long = |part: std::path::Component| name_length(part.as_os_str()) > LONGEST_NAME;
    let detail = match e.os_code {
        NAME_TOO_LONG => TOO_LONG,
        _ if e.code == Errc::NotFound && e.path.components().any(is_too_long) => TOO_LONG,
        NO_SUCH_NAME => NOT_A_NAME,
        _ => return e,
    };
    Error { code: Errc::InvalidArgument, detail: detail.into(), ..e }
}
const TOO_LONG: &str = "This file name is too long for the file system.";
/// Of a file or folder, as every disk has it that people use.
const LONGEST_NAME: usize = 255;

/// Only on Linux, of what is in no disk. See `is_made_up` there.
pub const MADE_UP: &str =
    "Furl skipped this system file because its size is unknown, and Furl can't verify that it read the entire file.";

/// Whether two paths lead to the same file or folder. False if one of them leads nowhere.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let a = identity(a);
    a.is_some() && a == identity(b)
}

/// Tells files apart on one disk and on several, whatever they are called and wherever they are moved: made of the number that a disk has for each file, and of what tells the disk from others. A version of an archive keeps a part of it
/// (`attributes::with_mark`), so if this ever gives other numbers, all files are read once more. Only for disks that keep these numbers when they are away for a while.
pub fn which_of(disk: u64, number: u64) -> u64 {
    hash_leaf([disk, number].map(u64::to_le_bytes).as_flattened(), 0).max(1)
}

/// What stands where a new file is wanted: enough to notice when it is another one, or has other contents.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Occupant {
    /// None if nobody may look at it.
    pub which: Option<Identity>,
    pub size: u64,
    pub modified: u64,
}

/// Something that is read like a file, although nobody has written one. Or a file that lies somewhere else and can be written to as well, see `mount`.
///
/// Many threads ask at the same time, and as long as one of them waits for an answer nobody can cancel what it is doing. So whatever goes through a network has to end within a few seconds, and take large requests apart.
///
/// People see the errors as they are. If one from a mounted file has the code `Errc::Io`, the connection is lost, and nothing more is asked until somebody opens the file anew. Any other one is an answer that is only about this request, and so is one whose `os_code` says that the disk
/// does not read this place (`is_refusal`). So the code that a system has for a broken connection must not end up there: a timeout has the same one for a disk and for a network.
pub trait MadeUp: Send + Sync {
    fn size(&self) -> u64;
    /// Returns fewer bytes only at the end. Whoever asks twice has to get the same, if it `is_still`.
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize>;
    /// The same for something that nobody changes as long as the file is open, so that it can be kept for the next time.
    fn read_lasting(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.read_at(offset, to)
    }
    /// Nobody can change what it is made of. Of a file that is mounted: nobody else does so while somebody has it open, and if that is not certain any more, because a connection was lost for example, all that comes afterwards has to fail.
    fn is_still(&self) -> bool;
    /// Hears which contents the version before has, by their size and checksum. Only then, and only if it knows these very contents, may `as_before` say anything.
    fn comes_after(&self, _size: u64, _checksum: u64) {}
    /// If the megabyte with this number (`HASH_LEAF`) is for certain the same as some megabyte in the file's version before: the number of that one, and its checksum. Then nobody has to read it.
    /// In doubt, and if there is anything in it that has to be read, None.
    fn as_before(&self, _leaf: u64) -> Option<(u64, u64)> {
        None
    }
    /// Which megabyte of the version before, whether it has changed or not, was in the place of this one: Some(None) if there was none. None if nobody can tell.
    fn in_place_of(&self, _leaf: u64) -> Option<Option<u64>> {
        None
    }
    /// Hears the checksums of all megabytes as soon as all of them are known. Whether the version with them will count, nobody knows yet.
    fn has_leaves(&self, _leaves: &[u64]) {}
    /// Writes all of it, also behind the end.
    fn write_at(&self, _offset: u64, _from: &[u8]) -> Result {
        Err(only_to_be_read())
    }
    /// Does not come back before all that has been written is there for good, whatever happens over there.
    fn flush(&self) -> Result {
        Err(only_to_be_read())
    }
    fn set_size(&self, _size: u64) -> Result {
        Err(only_to_be_read())
    }
    /// The PC on which it lies, if that is known: then it lies on no drive of this one, unless this is that PC.
    fn server(&self) -> Option<SocketAddr> {
        None
    }
    /// What marks it as coming from the internet, like that of a file on the disk.
    fn web_mark(&self) -> Vec<u8> {
        Vec::new()
    }
    /// The file on the disk that it is a part of, if it lies in one.
    fn lies_in(&self) -> Option<&Path> {
        None
    }
}
fn only_to_be_read() -> Error {
    Error::new(Errc::Unsupported, "This file can only be read.", "")
}
impl core::fmt::Debug for dyn MadeUp {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{} bytes that are made up", self.size())
    }
}

static NEVER_MAP: AtomicBool = AtomicBool::new(false);
/// Files are only mapped into memory on disks whose file system is known to do that well. This treats all disks as if they had another one, for
/// tests.
pub fn never_map(never: bool) {
    NEVER_MAP.store(never, Ordering::Relaxed);
}
/// What NTFS can do is not what every disk can do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Disk {
    AsItIs,
    /// A pool of several disks: nothing takes the place of a file while that is open, not even if it is Furl that has it open.
    Pool,
    /// Memory cards, some network drives, the folders of WSL: that neither, and files have no numbers to know them by. The last ones have no locks, too.
    Poor,
}
static DISK: AtomicU8 = AtomicU8::new(Disk::AsItIs as u8);
/// Treats all disks like one of this kind where files are compared, locked and replaced, for tests. `never_map` is about reading and writing.
pub fn pretend(disk: Disk) {
    DISK.store(disk as u8, Ordering::Relaxed);
}
/// Whether it can only do what this kind can, or even less.
fn is_only_a(disk: Disk) -> bool {
    DISK.load(Ordering::Relaxed) >= disk as u8
}
static PART_SIZE: AtomicU64 = AtomicU64::new(16 << 20);
/// Big files that are being made are mapped in parts of so many bytes: 16 MB unless a test wants something else, always a
/// multiple of `HASH_LEAF`.
pub fn part_size() -> u64 {
    PART_SIZE.load(Ordering::Relaxed)
}
/// Not to be changed while anything is extracted.
pub fn set_part_size(bytes: u64) {
    PART_SIZE.store(bytes, Ordering::Relaxed);
}

/// What disks read at once, or a multiple of it, and where it has to lie in memory for that.
#[repr(align(4096))]
struct Sector([u8; Self::SIZE]);
impl Sector {
    const SIZE: usize = 4096;
}

/// Below this a plain read is quicker than setting up a mapping.
const MAP_FROM: u64 = 256 * 1024;

impl File {
    pub fn open(path: &Path) -> Result<Self> {
        elsewhere::open(path, How::Read, || Self::open_here(path))
    }
    /// To write to a file that is there. As long as it is open nobody can open it like this once more, but others can read it. With `alone` nobody may even be reading it. On Linux only Furl itself keeps to that.
    pub fn open_to_change(path: &Path, alone: bool) -> Result<Self> {
        let how = if alone { How::Alone } else { How::Change };
        elsewhere::open(path, how, || Self::change_here(path, alone))
    }
    /// Then nothing works that the system would have to do.
    pub fn is_made_up(&self) -> bool {
        self.made().is_some()
    }
    /// Like `read()`, for what nobody changes as long as this file is open. If it lies elsewhere, that is not asked for twice if there is room to keep it.
    pub fn read_lasting(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        match self.made() {
            Some(made) => made.read_lasting(offset, to),
            None => self.read(offset, to, true),
        }
    }
    /// Like `read_at()`, but in steps: `seen` is called for every `step` bytes as soon as they are there and still in the
    /// cache, with their position in `to`. `together`: other threads read the same file at the same time. They would have
    /// to take turns with `read_at()`.
    pub fn read_steps(
        &self, offset: u64, to: &mut [u8], together: bool, step: usize, mut seen: impl FnMut(&[u8], usize),
    ) -> Result<usize> {
        let mut done = 0;
        while done < to.len() {
            let n = step.min(to.len() - done);
            let part = &mut to[done..done + n];
            let from = offset + done as u64;
            let got = match together.then(|| self.read_beside_others(from, part)).flatten() {
                Some(Ok(got)) => got,
                // a disk that cannot read something takes its time to say so, and would do that once more
                Some(Err(code)) if is_refusal(code) => return Err(error_of(code, self.path())),
                // the plain way also tells what went wrong
                _ => self.read_at(from, part)?,
            };
            if got != 0 {
                seen(&part[..got], done);
            }
            done += got;
            if got < n {
                break;
            }
        }
        Ok(done)
    }
    /// Whether the disk itself can read here, and not only the memory of the PC, which may have it still.
    fn answers_at(&self, offset: u64) -> bool {
        let mut some = Sector([0; Sector::SIZE]);
        refused::refuses(self.path(), offset, Sector::SIZE).is_none()
            && self.read_past_the_cache(offset, &mut some).unwrap_or_else(|| self.read_at(offset, &mut some.0).is_ok())
    }
    /// The same without anybody watching.
    pub fn read(&self, offset: u64, to: &mut [u8], together: bool) -> Result<usize> {
        self.read_steps(offset, to, together, 1 << 20, |_, _| {})
    }
}

/// Fills a file from front to back although its pieces come from many threads and in any order. Files that are not mapped
/// need that: whoever writes beyond the end makes the file system fill the gap with zeros on the disk first, which takes
/// up to a hundred times as long as the data itself.
pub struct FrontToBack {
    state: Mutex<Filling>,
    idle: Condvar,
}
struct Filling {
    waiting: BTreeMap<u64, Waiting>,
    next: u64,
    busy: bool,
    broken: bool,
}
enum Waiting {
    Copy(Vec<u8>),
    Stays(Sent<*const [u8]>),
}
impl Waiting {
    fn data(&self) -> &[u8] {
        match self {
            Waiting::Copy(data) => data,
            Waiting::Stays(data) => unsafe { &*data.get() },
        }
    }
}
impl FrontToBack {
    pub fn new(begin: u64) -> Self {
        let state = Filling { waiting: BTreeMap::new(), next: begin, busy: false, broken: false };
        Self { state: Mutex::new(state), idle: Condvar::new() }
    }
    /// Writes a piece if everything before it is there, and then what has been waiting behind it. Otherwise the piece waits,
    /// as a copy unless the data `stays` where it is. Reports each error once, to whoever was writing.
    ///
    /// # Safety
    /// What `stays` is there and does not change until `settle()` or until this goes.
    pub unsafe fn write(&self, file: &File, offset: u64, data: &[u8], stays: bool) -> Result {
        let mut s = lock(&self.state);
        if s.broken || data.is_empty() {
            return Ok(());
        }
        if offset < s.next {
            // a second time
            drop(s);
            return file.write_at(offset, data);
        }
        if s.busy || offset != s.next {
            // whoever is writing takes it along if it is its turn by then
            let piece = if stays { Waiting::Stays(Sent(data)) } else { Waiting::Copy(heap::copy_of(data)) };
            s.waiting.insert(offset, piece);
            return Ok(());
        }
        s.busy = true;
        let (mut offset, mut taken) = (offset, Waiting::Stays(Sent(data)));
        loop {
            drop(s);
            let r = file.write_at(offset, taken.data());
            s = lock(&self.state);
            if r.is_err() {
                s.broken = true;
                s.waiting.clear();
            }
            s.next += taken.data().len() as u64;
            let next = s.next;
            match s.waiting.remove(&next) {
                Some(piece) => (offset, taken) = (next, piece),
                None => {
                    s.busy = false;
                    self.idle.notify_all();
                    return r;
                }
            }
        }
    }
    /// Waits for threads that are still writing. Call it when all pieces have come and before the file is closed. False if a
    /// write has failed or a piece has never come.
    #[must_use]
    pub fn settle(&self) -> bool {
        let mut s = lock(&self.state);
        while s.busy {
            s = wait(&self.idle, s);
        }
        !s.broken && s.waiting.is_empty()
    }
}

/// Makes a folder, and those above it that are missing. False if it is there already.
pub fn make_folder(p: &Path) -> Result<bool> {
    let name = name_for(p);
    let make = || match create_folder(&name).map_err(|e| error_of(e, p))? {
        true => Ok(true),
        false if facts_of(p)?.folder => Ok(false),
        false => Err(Error::new(Errc::AlreadyExists, "", p)),
    };
    match (make(), p.parent()) {
        (Err(e), Some(above)) if e.code == Errc::NotFound && !above.as_os_str().is_empty() && above != p => {
            make_folder(above).map_err(|above| Error { path: p.to_path_buf(), ..above })?;
            make()
        }
        (done, _) => done,
    }
}
/// What marks a file as coming from the internet, to be handed on to files made from it. Empty if it does not.
pub fn web_mark(path: &Path) -> Vec<u8> {
    elsewhere::web_mark(path).unwrap_or_else(|| web_mark_here(path))
}
/// Where something from an archive goes. `name`: with '/', in a folder.
pub fn local_path(folder: &Path, name: &str) -> PathBuf {
    let mut p = folder.to_path_buf();
    p.extend(name.split('/').map(disk_name));
    p
}

#[cfg(test)]
thread_local!(static FLUSHED: core::cell::Cell<u32> = const { core::cell::Cell::new(0) });

/// It is another one than a moment ago.
pub fn changed_meanwhile(path: &Path) -> Error {
    let detail = "The archive changed while Furl was working. Your changes weren't saved. Try again.";
    Error::new(Errc::InvalidArgument, detail, path)
}
/// What stands where an archive is going to be made or changed. Two jobs that change the same one at the same time both begin with what is there, and what one of them has added would be gone with the other.
#[derive(Default)]
pub struct Original {
    /// As long as this is open nobody else begins to change it.
    held: Option<Arc<File>>,
    /// None: there was nothing.
    facts: Option<What>,
}
/// Which file, its size and its time.
type What = (Option<Identity>, u64, u64);
impl Original {
    /// Fails if somebody else is changing it already. Everybody can go on reading it.
    pub fn hold(path: &Path) -> Result<Self> {
        elsewhere::refuse_to_replace(path)?;
        let held = File::open_to_replace(path)?;
        let facts = Self::look(path);
        // somebody may have been done with it before that
        if facts.as_ref().is_none_or(|(id, ..)| *id != held.identity()) {
            return Err(error_of(IN_USE[0], path));
        }
        Ok(Self { held: Some(Arc::new(held)), facts })
    }
    /// For whoever has it open to change it, which keeps others away as well.
    pub fn of(file: &Arc<File>) -> Self {
        Self { held: Some(file.clone()), facts: Self::look(file.path()) }
    }
    fn look(path: &Path) -> Option<What> {
        let facts = facts_of(path).ok()?;
        Some((identity(path), facts.size, facts.modified))
    }
    /// Another file takes its place, if it is as it was.
    fn give_way(self, from: &Name, to: &Name, path: &Path) -> Result {
        let changed = || changed_meanwhile(path);
        let Self { mut held, facts } = self;
        // it stays while the file is closed for a moment
        let _claim = held.as_ref().map(|file| file.claim());
        if facts.is_none() {
            return rename(from, to, false).map_err(|e| match classify(e) {
                Errc::AlreadyExists => changed(),
                _ => error_of(e, path),
            });
        }
        let hold = || File::open_to_replace(path).map(Arc::new).map_err(|e| e.os_code);
        let mut is_changed = false;
        let done = patiently(to, || {
            // From the look at it until it is replaced: whoever is interrupted in between could replace what another Furl has made meanwhile.
            let _turn = Turn::take();
            // Somebody else may have it since the last attempt, or may be done with it by now.
            let busy = if held.is_none() { hold().map(|file| held = Some(file)).err() } else { None };
            is_changed = Self::look(path) != facts;
            if is_changed {
                return Ok(());
            }
            if let Some(e) = busy {
                return Err(e);
            }
            if !is_only_a(Disk::Pool) && replace(from, to, true).is_ok() {
                return Ok(());
            }
            // "Access denied" does not say who is in the way. On many disks that is Furl itself, as long as it has the old one open. So it lets go of it, but only for
            // this one attempt: while Furl waits for the next one nobody else may begin to change it.
            held = None;
            let done = replace(from, to, false);
            if done.is_err() {
                held = hold().ok();
            }
            done
        });
        if is_changed { Err(changed()) } else { done.map_err(|e| error_of(e, path)) }
    }
}
/// What becomes of a file that has the name of a new one.
pub enum There {
    /// It is replaced, whatever it is.
    Goes,
    /// It stays, and the new one gets a number.
    Stays,
    /// It is replaced if it is this one. Otherwise nothing comes of the new one.
    IsStill(Original),
}

/// A file that is written under another name and takes the place of `target` when it is complete. If that does not happen,
/// whatever the reason, nothing of it stays behind.
pub struct NewFile {
    target: PathBuf,
    /// Where it goes instead, because something else is there.
    placed: Option<PathBuf>,
    temporary: PathBuf,
    // The same as the system wants them, made early so that nothing can fail at the end.
    from: Name,
    to: Name,
    file: Option<Arc<File>>,
    /// The file, under its temporary name.
    there: bool,
}
impl NewFile {
    pub fn new(target: &Path) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let (process, time) = (std::process::id(), now() / 10_000 % 100_000);
        Self::called(target, || format!(".{process}-{time}-{}.tmp", COUNT.fetch_add(1, Ordering::Relaxed) + 1))
    }
    /// `end`: another one each time.
    fn called(target: &Path, mut end: impl FnMut() -> String) -> Result<Self> {
        elsewhere::refuse_to_replace(target)?;
        let refuse = |os_code| Error {
            code: Errc::InvalidArgument,
            detail: if os_code == NAME_TOO_LONG { TOO_LONG } else { NOT_A_NAME }.into(),
            path: target.to_path_buf(),
            os_code,
        };
        let folder = target.parent().unwrap_or(Path::new(""));
        let to = name_for(target);
        let mut tries = 0;
        let (temporary, from, file) = loop {
            // not after all the work
            let leaf = temporary_name(target.file_name().unwrap_or_default(), &end());
            let temporary = folder.join(leaf.ok_or_else(|| refuse(NAME_TOO_LONG))?);
            let from = name_for(&temporary);
            match File::create(&temporary, false) {
                Ok(file) => break (temporary, from, file),
                // It belongs to somebody else: another PC can have a process with the same number, and work in the same folder.
                Err(e) if e.code == Errc::AlreadyExists && tries < 1000 => tries += 1,
                Err(e) => {
                    return Err(match e.os_code {
                        NO_SUCH_NAME => refuse(e.os_code),
                        // it is not the new file that is missing
                        NO_SUCH_FOLDER => Error { path: folder.to_path_buf(), ..e },
                        _ => Error { path: target.to_path_buf(), ..e },
                    });
                }
            }
        };
        Ok(Self {
            target: target.to_path_buf(),
            placed: None,
            temporary,
            from,
            to,
            file: Some(Arc::new(file)),
            there: true,
        })
    }
    pub fn file(&self) -> &Arc<File> {
        self.file.as_ref().unwrap()
    }
    pub fn temporary(&self) -> &Path {
        &self.temporary
    }
    pub fn target(&self) -> &Path {
        &self.target
    }
    /// Closes the file, for others who are to write to it.
    pub fn close(&mut self) {
        self.file = None;
    }
    /// Gives the file its name, in one step that nothing can come between. Returns the path that it has in the end.
    pub fn put_in_place(mut self, web_mark: &[u8], there: There) -> Result<PathBuf> {
        // Windows and Linux write names to the disk before contents. If the power fails in between, the old archive is gone and the new one full of zeros,
        // and what was in there may be nowhere else any more.
        if let (There::IsStill(Original { facts: Some(_), .. }), Some(file)) = (&there, &self.file) {
            file.flush()?;
        }
        self.close();
        set_web_mark(&self.temporary, web_mark);
        let keep_existing = match there {
            There::Goes => false,
            There::Stays => true,
            There::IsStill(original) => {
                original.give_way(&self.from, &self.to, &self.target)?;
                self.there = false;
                return Ok(core::mem::take(&mut self.target));
            }
        };
        let mut number = 2;
        while let Err(e) = rename(&self.from, &self.to, !keep_existing) {
            let e = error_of(e, &self.target);
            if !keep_existing || e.code != Errc::AlreadyExists {
                return Err(e);
            }
            let next = numbered_archive(&self.target, number);
            self.to = name_for(&next);
            self.placed = Some(next);
            number += 1;
        }
        self.there = false;
        Ok(self.placed.take().unwrap_or_else(|| core::mem::take(&mut self.target)))
    }
    /// The same under a name that nobody has: the first of these that is free.
    pub fn put_beside(mut self, web_mark: &[u8], mut name: impl FnMut() -> PathBuf) -> Result<PathBuf> {
        self.close();
        set_web_mark(&self.temporary, web_mark);
        loop {
            let path = name();
            match rename(&self.from, &name_for(&path), false) {
                Ok(()) => {
                    self.there = false;
                    return Ok(path);
                }
                Err(e) if classify(e) == Errc::AlreadyExists => {}
                Err(e) => return Err(error_of(e, &path)),
            }
        }
    }
    /// The same if somebody has said that the old file may go, whatever it is. If this fails it is still there.
    pub fn replace(mut self, web_mark: &[u8]) -> Result {
        let swapped = || match &self.file {
            Some(file) => file.take_place_of(&self.to),
            None => take_place_of(&self.from, &self.to),
        };
        if web_mark.is_empty() && swapped() {
            self.there = false;
            return Ok(());
        }
        let to = self.to.clone();
        let lock = unlock(&to);
        let done = self.put_in_place(web_mark, There::Goes);
        if let (Err(_), Some(attributes)) = (&done, lock) {
            lock_again(&to, attributes);
        }
        done.map(|_| ())
    }
}
impl Drop for NewFile {
    fn drop(&mut self) {
        self.close();
        if self.there {
            delete(&self.from);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for a test, gone in the end.
    struct Folder(PathBuf);
    impl Folder {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("furl-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Who changes an archive only has the old one until the new one is on the disk, and not only in the memory of the system.
    #[test]
    fn a_changed_archive_is_on_the_disk() {
        let folder = Folder::new("flushed");
        let path = folder.0.join("a.furl");
        let flushed = || FLUSHED.with(core::cell::Cell::get);
        let mut before = flushed();
        for (there, flushes) in [(false, 0), (true, 1)] {
            let original = if there { Original::hold(&path).unwrap() } else { Original::default() };
            let new = NewFile::new(&path).unwrap();
            new.file().write_at(0, if there { b"two" } else { b"one" }).unwrap();
            new.put_in_place(b"", There::IsStill(original)).unwrap();
            assert_eq!(flushed(), before + flushes, "an old one: {there}");
            before = flushed();
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"two");
    }

    #[test]
    fn files_come_and_go() {
        let folder = Folder::new("files");
        let path = folder.0.join("a.bin");
        let data: Vec<u8> = (0..3_000_000u32).map(|i| (i ^ i >> 9) as u8).collect();
        {
            let f = File::create(&path, false).unwrap();
            f.write_at(5, &data).unwrap();
            f.write_at(0, b"12345").unwrap();
            f.set_modified(131_000_000_000_000_000).unwrap();
        }
        assert_eq!(File::create(&path, false).err().unwrap().code, Errc::AlreadyExists);
        let f = File::open(&path).unwrap();
        assert_eq!(f.size().unwrap(), 3_000_005);
        for together in [false, true] {
            let mut back = vec![0; data.len() + 100];
            let mut steps = Vec::new();
            let n = f.read_steps(5, &mut back, together, 1 << 20, |x, at| steps.push((x.len(), at))).unwrap();
            assert_eq!((n, back[..n] == data[..]), (data.len(), true));
            assert_eq!(steps, [(1 << 20, 0), (1 << 20, 1 << 20), (data.len() - (2 << 20), 2 << 20)]);
            assert_eq!(f.read(4_000_000, &mut back, together).unwrap(), 0);
        }
        drop(f);
        let new = NewFile::new(&path).unwrap();
        new.file().write_at(0, b"new").unwrap();
        let temporary = new.temporary().to_path_buf();
        assert!(temporary.exists());
        assert_eq!(new.put_in_place(b"[ZoneTransfer]\r\nZoneId=3\r\n", There::Goes).unwrap(), path);
        assert!(!temporary.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(web_mark(&path), if cfg!(windows) { &b"[ZoneTransfer]\r\nZoneId=3\r\n"[..] } else { b"" });
        // several that want the same name at the same time: nobody loses anything
        std::fs::create_dir(folder.0.join("b (3).tar.gz")).unwrap();
        let places = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (folder, places) = (&folder.0, &places);
                scope.spawn(move || {
                    let new = NewFile::new(&folder.join("b.tar.gz")).unwrap();
                    new.file().write_at(0, &[i]).unwrap();
                    let place = new.put_in_place(b"", There::Stays).unwrap();
                    assert_eq!(std::fs::read(&place).unwrap(), [i]);
                    lock(places).push(place);
                });
            }
        });
        let mut places = places.into_inner().unwrap();
        places.sort();
        let names = ["b (2)", "b (4)", "b (5)", "b (6)", "b (7)", "b (8)", "b (9)", "b"];
        assert_eq!(places, names.map(|name| folder.0.join(format!("{name}.tar.gz"))));
        let temporary = NewFile::new(&path).unwrap().temporary().to_path_buf();
        assert!(!temporary.exists() && path.exists());
        assert_eq!(File::open(&folder.0.join("none")).err().unwrap().code, Errc::NotFound);
        let nowhere = NewFile::new(&folder.0.join("no/b")).err().unwrap();
        assert_eq!((nowhere.code, nowhere.path), (Errc::NotFound, folder.0.join("no")));
        if cfg!(windows) {
            let e = NewFile::new(&folder.0.join("a?b")).err().unwrap();
            assert_eq!((e.code, e.os_code), (Errc::InvalidArgument, NO_SUCH_NAME));
        }
        let e = NewFile::new(&folder.0.join("a".repeat(256))).err().unwrap();
        assert_eq!((e.code, e.os_code), (Errc::InvalidArgument, NAME_TOO_LONG));
    }

    /// Names for the time being are never taken from somebody else, neither from another job nor from a file that is just called like that.
    #[test]
    fn names_that_are_taken() {
        let folder = Folder::new("taken");
        let target = folder.0.join("a.furl");
        let theirs = folder.0.join(temporary_name(target.file_name().unwrap(), "-1.tmp").unwrap());
        std::fs::write(&theirs, b"somebody else's").unwrap();
        let made = |ends: &[&str]| {
            let mut ends = ends.iter();
            NewFile::called(&target, || ends.next().expect("it tries once more than it has to").to_string()).unwrap()
        };
        let first = made(&["-1.tmp", "-1.tmp", "-2.tmp"]);
        first.file().write_at(0, b"first").unwrap();
        // another job that comes to the same names while the first one works
        let second = made(&["-1.tmp", "-2.tmp", "-3.tmp"]);
        second.file().write_at(0, b"second").unwrap();
        assert!(first.temporary() != theirs && second.temporary() != theirs && first.temporary() != second.temporary());
        let place = first.temporary().to_path_buf();
        drop(second); // it gives up, and only takes away what is its own
        assert_eq!(std::fs::read(&place).unwrap(), b"first");
        first.put_in_place(b"", There::Goes).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"first");
        assert_eq!(std::fs::read(&theirs).unwrap(), b"somebody else's");
        assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 2);
        // no name is free: an error, and not for ever
        assert_eq!(NewFile::called(&target, || "-1.tmp".into()).err().unwrap().code, Errc::AlreadyExists);
    }

    #[test]
    fn from_front_to_back() {
        let folder = Folder::new("order");
        let f = File::create(&folder.0.join("x"), true).unwrap();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7 >> 3) as u8).collect();
        let order = FrontToBack::new(0);
        std::thread::scope(|scope| {
            for t in 0..4 {
                let (order, f, data) = (&order, &f, &data);
                scope.spawn(move || {
                    for i in (0..100).rev().filter(|i| i % 4 == t) {
                        unsafe { order.write(f, i * 1000, &data[i as usize * 1000..][..1000], i % 3 == 0) }.unwrap();
                    }
                });
            }
        });
        assert!(order.settle());
        let mut back = vec![0; data.len()];
        f.read_at(0, &mut back).unwrap();
        assert!(back == data);
        let gap = FrontToBack::new(0);
        unsafe { gap.write(&f, 10, b"x", false) }.unwrap();
        assert!(!gap.settle());
    }

    #[test]
    fn mappings() {
        let folder = Folder::new("map");
        let f = File::create(&folder.0.join("x"), true).unwrap();
        let data: Vec<u8> = (0..20_000_000u32).map(|i| (i.wrapping_mul(0x9e37_79b1) >> 24) as u8).collect();
        for together in [false, true] {
            f.set_size(0).unwrap();
            let map = if together {
                Mapping::in_parts(&f, data.len() as u64)
            } else {
                Mapping::for_writing(&f, 0, data.len() as u64, false)
            };
            // a disk without mappings is no failure
            let Some(map) = map.unwrap() else { return };
            for (i, part) in data.chunks(1 << 20).enumerate() {
                assert!(unsafe { map.put((i as u64) << 20, part) });
            }
            map.let_go(0);
            drop(map);
            let mut back = vec![0; data.len()];
            f.read_at(0, &mut back).unwrap();
            assert!(back == data);
        }
        let view = View::of(&f, 70_001, 1_000_000).unwrap();
        assert!(unsafe { core::slice::from_raw_parts(view.data(), view.len()) } == &data[70_001..1_070_001]);
        assert!(View::of(&f, 0, data.len() as u64 + 1).is_none());
    }

    #[test]
    fn folders_are_listed_in_order() {
        let folder = Folder::new("scan");
        for (name, size) in [("b/2.txt", 5), ("b/c/3.txt", 0), ("a/1.tmp", 1), ("a/1.txt", 7), ("z.txt", 2)] {
            let path = folder.0.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, vec![1; size]).unwrap();
        }
        let pool = crate::base::pool::Pool::new(4).unwrap();
        let inputs = [
            crate::Input { source: folder.0.clone(), archive_path: "x\\y/".into() },
            folder.0.join("z.txt").into(),
            folder.0.join("none").into(),
        ];
        let seen = AtomicU32::new(0);
        let list = |more: bool| {
            scan(&inputs, &["*.tmp".into()], Outward::Follow, None, &pool, &|_| {
                seen.fetch_add(1, Ordering::Relaxed);
                more
            })
        };
        let Scanned { found, missed, outside, .. } = list(true).unwrap();
        assert!(outside.is_empty());
        let names: Vec<(&str, u64)> = found.iter().map(|f| (&f.name[..], f.size)).collect();
        let expected = [
            ("x/y", 0),
            ("x/y/a", 0),
            ("x/y/b", 0),
            ("x/y/z.txt", 2),
            ("x/y/a/1.txt", 7),
            ("x/y/b/2.txt", 5),
            ("x/y/b/c", 0),
            ("x/y/b/c/3.txt", 0),
            ("z.txt", 2),
        ];
        assert_eq!(names, expected);
        assert_eq!(seen.load(Ordering::Relaxed), 9);
        assert_eq!((missed.len(), missed[0].0.reason.code, &*missed[0].1), (1, Errc::NotFound, "none"));
        assert!(matches!(list(false), Err(crate::base::Fault::Cancelled)));
    }
}
