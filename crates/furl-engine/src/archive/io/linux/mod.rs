//! Files and folders of Linux: positional reads and writes from many threads, links, modes, times.
mod claim;
mod mapping;
mod names;

use core::ffi::{c_int, c_long, c_void};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::ErrorKind;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;

use libc::*;

pub use claim::{Claim, Turn};
pub use mapping::{Mapping, View, load_soon};
pub use names::{
    CASE_MATTERS, Name, archive_name, disk_name, key_of, key_of_path, name_for, name_for_others, name_from_outside,
    name_length, pattern_for, shown_path, text_from_outside, usual_path, without_case,
};

use super::scan::Facts;
use super::{Disk, MADE_UP, MadeUp, Occupant, Sector, error_of, is_only_a, refused, which_of};
use crate::archive::attributes::{self, READ_ONLY, from_mode, mode_of};
use crate::base::hash::hash_leaf;
use crate::base::heap::Roomy;
use crate::{Errc, Error, Result};

pub const WRITE_FAULT: u32 = EIO as u32;
/// Linux has no number for this. A file that ends too early is told by the text.
pub const END_OF_FILE: u32 = ENODATA as u32;
/// What it says of files that somebody else has open.
pub const IN_USE: [u32; 2] = [EAGAIN as u32, ETXTBSY as u32];
pub const NAME_TOO_LONG: u32 = ENAMETOOLONG as u32;
pub const NO_SUCH_NAME: u32 = EINVAL as u32;
pub const NO_SUCH_FOLDER: u32 = ENOENT as u32;
/// For something that is damaged in a file that is no file of the system. A refusal like that of a disk, see `is_refusal`.
pub const DAMAGED: u32 = EUCLEAN as u32;
pub const NOT_A_NAME: &str = "The disk does not take this name for a file.";
/// Whether links can be made of what archives say about them.
pub const HAS_LINKS: bool = true;
/// What folders say about their files can be older than the files.
pub const LISTINGS_LAG: bool = false;
/// Whether files have the modes that TAR archives and others tell.
pub const HAS_MODES: bool = true;

pub fn classify(e: u32) -> Errc {
    match e as c_int {
        ENOENT | ENOTDIR | ENAMETOOLONG | EINVAL => Errc::NotFound,
        EACCES | EPERM | EROFS | ETXTBSY | EISDIR | EBUSY | EAGAIN => Errc::AccessDenied,
        EEXIST | ENOTEMPTY => Errc::AlreadyExists,
        ENOSPC | EDQUOT | EFBIG => Errc::DiskFull,
        ENOMEM => Errc::OutOfMemory,
        _ => Errc::Io,
    }
}
/// Whether a disk says with this that it cannot read a place, which need not go for others.
pub fn is_refusal(e: u32) -> bool {
    matches!(e as c_int, EIO | EBADMSG | EILSEQ | EUCLEAN | EREMOTEIO | ETIMEDOUT)
}
/// Of the last call of a function of the system by this thread.
pub fn last_code() -> u32 {
    unsafe { *__errno_location() as u32 }
}
/// The same as an error that concerns this path.
fn last_error(path: &Path) -> Error {
    error_of(last_code(), path)
}
/// Again when a signal has come between.
fn again<T: PartialEq + From<i8>>(mut call: impl FnMut() -> T) -> T {
    loop {
        let r = call();
        if r != T::from(-1) || last_code() != EINTR as u32 {
            return r;
        }
    }
}

const SECOND: i64 = 10_000_000; // archives count steps of 100 ns, from 1601 on
const UNTIL_1970: i64 = 11_644_473_600;
/// The time as archives want it.
fn ticks(seconds: i64, ns: i64) -> u64 {
    // what lies beyond that is no time at which a file was written
    let seconds = seconds.saturating_add(UNTIL_1970).clamp(0, i64::MAX / SECOND - 1);
    (seconds * SECOND + ns / 100) as u64
}
fn time_of(t: u64) -> timespec {
    let t = t.min(i64::MAX as u64) as i64;
    timespec { tv_sec: t / SECOND - UNTIL_1970, tv_nsec: (t % SECOND * 100) as c_long }
}
const LEAVE_IT: timespec = timespec { tv_sec: 0, tv_nsec: UTIME_OMIT };
/// What a file gets. 0 stands for a date that nobody knows, and then the file keeps the one it has, as with Windows.
fn new_time(t: u64) -> timespec {
    if t == 0 { LEAVE_IT } else { time_of(t) }
}
pub fn now() -> u64 {
    let t = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    ticks(t.as_secs() as i64, t.subsec_nanos().into())
}

// ---- files

/// Most bytes for one call.
const MOST: usize = 1 << 30;

pub struct File {
    /// Or what it is made of, if it is made up.
    file: core::result::Result<OwnedFd, Arc<dyn MadeUp>>,
    path: PathBuf,
    /// Opened to be changed, by nobody else.
    ours: bool,
    /// If it is to be changed or replaced.
    claim: Option<Claim>,
}
impl File {
    fn open_with(name: &Name, flags: c_int) -> core::result::Result<OwnedFd, u32> {
        let file = again(|| unsafe { open(name.as_ptr(), flags | O_CLOEXEC | O_NOCTTY, 0o666) });
        if file < 0 { Err(last_code()) } else { Ok(unsafe { OwnedFd::from_raw_fd(file) }) }
    }
    /// What is there already. Something that is no file, like a pipe, is not waited for.
    fn open_there(path: &Path, access: c_int) -> Result<Self> {
        let file = Self::open_with(&name_for(path), access | O_NONBLOCK).map_err(|e| error_of(e, path))?;
        let file = Self { file: Ok(file), path: path.to_path_buf(), ours: false, claim: None };
        if file.facts()?.st_mode & S_IFMT == S_IFREG { Ok(file) } else { Err(no_file(path)) }
    }
    pub(super) fn open_here(path: &Path) -> Result<Self> {
        Self::open_there(path, O_RDONLY)
    }
    /// A link itself: what is in this file is where it leads.
    pub fn open_link(path: &Path) -> Result<Self> {
        let target = fs::read_link(path).map_err(|e| error_of(e.raw_os_error().unwrap_or(EIO) as u32, path))?;
        // glibc has a function for this only since 2.27
        let file = unsafe { syscall(SYS_memfd_create, c"furl".as_ptr(), MFD_CLOEXEC) } as c_int;
        if file < 0 {
            return Err(last_error(path));
        }
        let file = unsafe { OwnedFd::from_raw_fd(file) };
        let file = Self { file: Ok(file), path: path.to_path_buf(), ours: false, claim: None };
        file.write_at(0, target.as_os_str().as_bytes())?;
        Ok(file)
    }
    /// Nobody else can change the file while it is open; fails if somebody could at the moment. Linux cannot promise that to ordinary programs, so
    /// it always fails, and whoever asks reads the file once instead of looking at it again and again.
    pub fn open_still(path: &Path) -> Result<Self> {
        Err(error_of(EBUSY as u32, path))
    }
    /// Nobody who is `held()` can be reading it if it is to be `alone`.
    pub(super) fn change_here(path: &Path, alone: bool) -> Result<Self> {
        let file = Self::open_there(path, O_RDWR)?.for_us_alone()?;
        if alone && !file.lock(F_WRLCK, READERS) {
            return Err(error_of(EAGAIN as u32, path));
        }
        Ok(Self { ours: true, ..file })
    }
    /// For a file that another one is going to replace. As long as this one is open nobody can open it like this once more, or to change it. Everybody can read it.
    pub fn open_to_replace(path: &Path) -> Result<Self> {
        Self::open_there(path, O_RDWR).or_else(|_| Self::open_here(path))?.for_us_alone()
    }
    /// The lock takes the right to write to the file, and not every disk has locks. Who has only the right to change its folder still replaces it. So there is a claim as well. Furl up to 1.5.6 only knows the lock, and
    /// so does whoever sees these files from another container.
    fn for_us_alone(mut self) -> Result<Self> {
        let s = self.facts()?;
        self.claim = Claim::to(s.st_dev, s.st_ino);
        // Somebody else may have replaced it, and be done, between the moment when it was opened and this one. Then this file has no name any more, and what is in the new one would be lost.
        let is_still_there = || identity(&self.path) == self.identity();
        let good = self.claim.is_some() && self.lock(F_WRLCK, WRITER) && is_still_there();
        if good { Ok(self) } else { Err(error_of(EAGAIN as u32, &self.path)) }
    }
    /// Lasts longer than the file is open, for as long as anybody has it.
    pub fn claim(&self) -> Option<Claim> {
        self.claim.clone()
    }
    /// Which file this is, whatever has its name by now. None if it is made up.
    pub fn identity(&self) -> Option<Identity> {
        self.facts().ok().map(|s| (s.st_dev, s.st_ino))
    }
    /// For an archive: as long as this file is open nobody else moves things around in it. False if somebody does so at the moment.
    pub fn held(&self) -> bool {
        self.ours || self.lock(F_RDLCK, READERS)
    }
    /// Locks a byte of the file for as long as it is open. True where there are no locks.
    fn lock(&self, how: c_int, byte: i64) -> bool {
        if is_only_a(Disk::Poor) {
            return true;
        }
        let mut l: flock = unsafe { core::mem::zeroed() };
        (l.l_type, l.l_whence, l.l_start, l.l_len) = (how as _, SEEK_SET as _, byte, 1);
        unsafe { fcntl(self.raw(), F_OFD_SETLK, &l) == 0 || !matches!(last_code() as c_int, EAGAIN | EACCES) }
    }
    /// Fails with `Errc::AlreadyExists` unless `replace`.
    pub fn create(path: &Path, replace: bool) -> Result<Self> {
        let name = name_for(path);
        // all that needs memory comes first: a file that has just been made must not stay behind when there is none left
        let path = path.to_path_buf();
        let make = || Self::open_with(&name, O_RDWR | O_CREAT | O_EXCL);
        let mut file = make();
        if replace && matches!(file, Err(e) if e == EEXIST as u32) {
            // The old file goes as a whole instead of being overwritten: it may be a link, or have other names elsewhere.
            if unsafe { unlink(name.as_ptr()) } != 0 {
                return Err(last_error(&path));
            }
            file = make();
        }
        match file {
            Ok(file) => Ok(Self { file: Ok(file), path, ours: false, claim: None }),
            Err(e) => Err(error_of(e, &path)),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// `path`: what messages call it.
    pub fn made_up(made: Arc<dyn MadeUp>, path: &Path) -> Self {
        Self { file: Err(made), path: path.to_path_buf(), ours: false, claim: None }
    }
    /// What it is made of, if it is made up.
    pub(super) fn made(&self) -> Option<&Arc<dyn MadeUp>> {
        self.file.as_ref().err()
    }
    /// -1 if it is made up: then nothing works that Linux would have to do.
    fn raw(&self) -> c_int {
        self.file.as_ref().map_or(-1, |f| f.as_raw_fd())
    }
    fn facts(&self) -> Result<stat64> {
        let mut s = unsafe { core::mem::zeroed() };
        if unsafe { fstat64(self.raw(), &mut s) } != 0 { Err(last_error(&self.path)) } else { Ok(s) }
    }
    pub fn size(&self) -> Result<u64> {
        if let Err(made) = &self.file {
            return Ok(made.size());
        }
        self.facts().map(|s| s.st_size as u64)
    }
    /// The stretches for which something is stored, all others are zeros: offsets and sizes. None if nobody can tell.
    pub fn stored(&self) -> Option<Vec<(u64, u64)>> {
        let (size, mut at, mut all) = (self.size().ok()? as i64, 0, Vec::new());
        while at < size {
            let begin = unsafe { lseek64(self.raw(), at, SEEK_DATA) };
            if begin < 0 {
                // there is nothing more, or the disk does not know
                return (last_code() == ENXIO as u32).then_some(all);
            }
            let end = unsafe { lseek64(self.raw(), begin, SEEK_HOLE) };
            if end <= begin {
                return None;
            }
            all.add((begin as u64, (end - begin) as u64));
            at = end;
        }
        Some(all)
    }

    /// Can be called by several threads at once, like all that follows. Returns fewer bytes only at the end of the file.
    pub fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        if let Err(made) = &self.file {
            return made.read_at(offset, to);
        }
        if let Some(code) = refused::refuses(&self.path, offset, to.len()) {
            return Err(error_of(code, &self.path));
        }
        let mut done = 0;
        while done < to.len() {
            let (rest, at) = (&mut to[done..], (offset + done as u64) as i64);
            let (data, n) = (rest.as_mut_ptr().cast::<c_void>(), rest.len().min(MOST));
            match again(|| unsafe { pread64(self.raw(), data, n, at) }) {
                0 => break,
                n if n < 0 => return Err(last_error(&self.path)),
                n => done += n as usize,
            }
        }
        Ok(done)
    }
    /// Reads while other threads read the same file, for systems where they would have to take turns with `read_at()`.
    pub(super) fn read_beside_others(&self, _offset: u64, _to: &mut [u8]) -> Option<core::result::Result<usize, u32>> {
        None
    }
    /// Whether the disk itself can read a sector, which begins at a multiple of its size. Nothing if nobody can ask for that here, as with files in memory.
    pub(super) fn read_past_the_cache(&self, offset: u64, to: &mut Sector) -> Option<bool> {
        self.file.as_ref().ok()?;
        let file = Self::open_with(&name_for(&self.path), O_RDONLY | O_DIRECT).ok()?;
        let n = again(|| unsafe { pread64(file.as_raw_fd(), to.0.as_mut_ptr().cast(), Sector::SIZE, offset as i64) });
        if n < 0 && last_code() == EINVAL as u32 { None } else { Some(n > 0) }
    }
    pub fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        if let Some(made) = self.made() {
            return made.write_at(offset, from);
        }
        let mut done = 0;
        while done < from.len() {
            let (rest, at) = (&from[done..], (offset + done as u64) as i64);
            let (data, n) = (rest.as_ptr().cast::<c_void>(), rest.len().min(MOST));
            match again(|| unsafe { pwrite64(self.raw(), data, n, at) }) {
                0 => return Err(error_of(WRITE_FAULT, &self.path)),
                n if n < 0 => return Err(last_error(&self.path)),
                n => done += n as usize,
            }
        }
        Ok(())
    }
    /// Does not come back before everything that has been written is on the disk, in whatever caches it was.
    pub fn flush(&self) -> Result {
        if let Some(made) = self.made() {
            return made.flush();
        }
        #[cfg(test)]
        crate::archive::io::FLUSHED.with(|n| n.set(n.get() + 1));
        if again(|| unsafe { fdatasync(self.raw()) }) != 0 { Err(last_error(&self.path)) } else { Ok(()) }
    }
    /// Every file is like that here, if the disk can do it.
    pub fn set_sparse(&self) {}
    pub fn set_size(&self, n: u64) -> Result {
        if let Some(made) = self.made() {
            return made.set_size(n);
        }
        if again(|| unsafe { ftruncate64(self.raw(), n as i64) }) != 0 { Err(last_error(&self.path)) } else { Ok(()) }
    }
    /// Deletes the file, unless there is another one under its name by now.
    pub fn discard(&self) {
        if let (Ok(mine), Ok(there)) = (self.facts(), fs::symlink_metadata(&self.path))
            && (mine.st_dev, mine.st_ino) == (there.dev(), there.ino())
        {
            delete(&name_for(&self.path));
        }
    }
    /// Files have no way of their own to do that here: `rename()` does it.
    pub fn take_place_of(&self, _name: &Name) -> bool {
        false
    }
    pub fn set_modified(&self, t: u64) -> Result {
        let times = [LEAVE_IT, new_time(t)];
        if unsafe { futimens(self.raw(), times.as_ptr()) } != 0 { Err(last_error(&self.path)) } else { Ok(()) }
    }
}
// Bytes that are locked. Whatever stands there can still be read and written.
const WRITER: i64 = 0;
const READERS: i64 = 1;

/// Most systems let a program have 1024 open files if it does not ask for more, and an archive can have more parts than that.
pub fn allow_many_files() {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) == 0 && limit.rlim_cur < limit.rlim_max {
            limit.rlim_cur = limit.rlim_max;
            libc::setrlimit(libc::RLIMIT_NOFILE, &limit);
        }
    }
}

fn no_file(path: &Path) -> Error {
    Error::new(Errc::Unsupported, "This is neither a file nor a folder.", path)
}

pub type Identity = (u64, u64);
/// What tells a file or folder from all others, whatever it is called. None if the path leads nowhere.
pub fn identity(path: &Path) -> Option<Identity> {
    fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}
/// Whether this file has more than one name on its disk. If nobody can tell, it may.
pub fn has_other_names(path: &Path) -> bool {
    fs::metadata(path).map_or(true, |m| m.nlink() > 1)
}

/// Of a file as well.
pub fn set_folder_times(path: &Path, modified: u64) -> Result {
    let times = [LEAVE_IT, new_time(modified)];
    let r = unsafe { utimensat(AT_FDCWD, name_for(path).as_ptr(), times.as_ptr(), AT_SYMLINK_NOFOLLOW) };
    if r != 0 { Err(last_error(path)) } else { Ok(()) }
}

/// What new files must not allow, as this program was started with it.
fn umask_here() -> u32 {
    static MASK: OnceLock<u32> = OnceLock::new();
    *MASK.get_or_init(|| {
        let told = fs::read_to_string("/proc/self/status").unwrap_or_default();
        let mask = told.lines().find_map(|line| line.strip_prefix("Umask:"));
        mask.and_then(|x| u32::from_str_radix(x.trim(), 8).ok()).unwrap_or(0o022)
    })
}
/// Who may do what with it. Files of which the archive says nothing are for everybody to read and for the owner to write. Nobody minds if that does
/// not work.
pub fn set_attributes(path: &Path, attributes: u32) {
    let folder = attributes & attributes::FOLDER != 0;
    let new = if folder { 0o777 } else { 0o666 } & !umask_here();
    set_mode(path, attributes, new);
}
/// The same for a file that was there before, which may have other rights.
pub fn change_attributes(path: &Path, attributes: u32) {
    if let Ok(m) = fs::symlink_metadata(path) {
        set_mode(path, attributes, m.mode() & 0o777);
    }
}
/// `now`: what it has.
fn set_mode(path: &Path, attributes: u32, now: u32) {
    let folder = attributes & attributes::FOLDER != 0;
    let usual = match (folder, attributes & READ_ONLY != 0) {
        (true, _) => 0o755,
        (_, true) => 0o444,
        _ => 0o644,
    };
    // whose files they become is for others to decide, so nobody gets the rights of their owner
    let wanted = mode_of(attributes).map_or(usual, |mode| mode & 0o777) & !umask_here();
    if wanted != now {
        unsafe { chmod(name_for(path).as_ptr(), wanted) };
    }
}
/// False if there is something already.
pub fn create_folder(name: &Name) -> core::result::Result<bool, u32> {
    if unsafe { mkdir(name.as_ptr(), 0o777) } == 0 {
        return Ok(true);
    }
    match last_code() {
        e if e == EEXIST as u32 => Ok(false),
        e => Err(e),
    }
}
/// Makes a link, unless `replace` only if there is nothing of that name. `target`: where it leads, as it stands in the archive.
pub fn make_link(target: &[u8], path: &Path, modified: Option<u64>, replace: bool) -> Result {
    let refuse = |e: c_int| error_of(e as u32, path);
    let to = std::ffi::CString::new(target).map_err(|_| refuse(EINVAL))?;
    let name = name_for(path);
    unsafe {
        if symlink(to.as_ptr(), name.as_ptr()) != 0 {
            if last_code() != EEXIST as u32 || !replace {
                return Err(last_error(path));
            }
            // It takes the place of what is there in one step: some disks take no links, and the old one must not be gone then.
            static COUNT: AtomicU32 = AtomicU32::new(0);
            let end = format!(".{}-{}.tmp", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
            let leaf =
                temporary_name(path.file_name().unwrap_or_default(), &end).ok_or_else(|| refuse(ENAMETOOLONG))?;
            let beside = name_for(&path.with_file_name(leaf));
            if symlink(to.as_ptr(), beside.as_ptr()) != 0 {
                return Err(last_error(path));
            }
            if libc::rename(beside.as_ptr(), name.as_ptr()) != 0 {
                let e = last_error(path);
                unlink(beside.as_ptr());
                return Err(e);
            }
        }
    }
    if let Some(t) = modified {
        let _ = set_folder_times(path, t);
    }
    Ok(())
}

/// A name for the time until a file is complete: that of the target with something else at the end. None if the target's own is too long.
pub fn temporary_name(target: &OsStr, end: &str) -> Option<OsString> {
    const LONGEST: usize = 255; // name that disks take
    let mut name = target.as_bytes();
    if name.len() > LONGEST {
        return None;
    }
    // not in the middle of a character: some disks take only UTF-8
    while name.len() + end.len() > LONGEST
        || (name.len() < target.len() && target.as_bytes()[name.len()] & 0xc0 == 0x80)
    {
        name = &name[..name.len() - 1];
    }
    Some(OsString::from_vec([name, end.as_bytes()].concat()))
}
/// In one step that nothing can come between. What has the name already is replaced or, unless `replace`, an error.
pub fn rename(from: &Name, to: &Name, replace: bool) -> core::result::Result<(), u32> {
    let (from, to) = (from.as_ptr(), to.as_ptr());
    let done = |r: c_int| if r == 0 { Ok(()) } else { Err(last_code()) };
    if replace {
        // what only its owner may read stays like that
        let mut s: stat64 = unsafe { core::mem::zeroed() };
        if unsafe { stat64(to, &mut s) } == 0 && s.st_mode & S_IFMT == S_IFREG {
            unsafe { chmod(from, s.st_mode & 0o777) };
        }
        return done(unsafe { libc::rename(from, to) });
    }
    if !is_only_a(Disk::Poor) {
        // glibc has a function for this only since 2.28
        let r = unsafe { syscall(SYS_renameat2, AT_FDCWD, from, AT_FDCWD, to, RENAME_NOREPLACE) };
        if r == 0 || !matches!(last_code() as c_int, EINVAL | ENOSYS | ENOTSUP) {
            return done(r as c_int);
        }
        // a second name does the same where disks do not know that ...
        if unsafe { link(from, to) } == 0 {
            unsafe { unlink(from) };
            return Ok(());
        }
        if last_code() == EEXIST as u32 {
            return Err(EEXIST as u32);
        }
    }
    // ... and some, like those of cameras, know neither. Other programs can still come in between.
    let _turn = Turn::take();
    let mut s = unsafe { core::mem::zeroed() };
    if unsafe { lstat64(to, &mut s) } == 0 { Err(EEXIST as u32) } else { done(unsafe { libc::rename(from, to) }) }
}
/// The same for a file that is there. Whether somebody has it `open` only matters on some network drives.
pub fn replace(from: &Name, to: &Name, _open: bool) -> core::result::Result<(), u32> {
    rename(from, to, true)
}
/// Whoever is in the way here does not go away after a moment.
pub fn patiently(_to: &Name, mut act: impl FnMut() -> core::result::Result<(), u32>) -> core::result::Result<(), u32> {
    act()
}
pub fn delete(name: &Name) {
    unsafe { unlink(name.as_ptr()) };
}
/// `rename()` does all of it here.
pub fn take_place_of(_from: &Name, _to: &Name) -> bool {
    false
}
/// Here it is the folder that decides who may replace a file.
pub fn unlock(_name: &Name) -> Option<u32> {
    None
}
pub fn lock_again(_name: &Name, _attributes: u32) {}
/// Whether another file can take the place of what is there, and how large that is. Who has it open does not matter here.
pub fn can_be_replaced(path: &Path) -> Result<u64> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => Err(error_of(EEXIST as u32, path)),
        Ok(m) => Ok(m.len()),
        Err(e) => Err(error_of(e.raw_os_error().unwrap_or(EIO) as u32, path)),
    }
}

/// Windows marks files that come from the internet. Linux does not.
pub(super) fn web_mark_here(_path: &Path) -> Vec<u8> {
    Vec::new()
}
pub fn set_web_mark(_path: &Path, _mark: &[u8]) {}
/// Where the drive begins on which that lies. Only Windows makes copies of drives, so here nobody has to know more.
pub fn volume_with(_real: &Path) -> Result<PathBuf> {
    Ok("/".into())
}

// ---- what is on the disk

/// What a file or folder lies on.
#[derive(Default)]
struct Ground {
    /// /proc, /sys and the like: nothing there is on a disk. The system makes up what is in a file when somebody reads it, and says before that it has 0 or 4096 bytes. So nobody
    /// can tell whether it was read as a whole, and in archives such files would be empty.
    is_made_up: bool,
    numbers: Numbers,
}
/// The number that a disk has for a file says which one it is, together with something that tells it from the files of other disks.
#[derive(Clone, Copy, Default)]
enum Numbers {
    /// Files have another number whenever the disk has been away, as on FAT, or it is up to somebody else, as on network drives and with FUSE.
    #[default]
    Change,
    /// With this number of the disk.
    With(u64),
    /// With the time when the file was made, which nobody can set. The disk itself is called something else for every snapshot, or for every place where it is plugged in.
    /// If nobody has noted that time, only the number counts, and two disks can have the same one.
    WithBirth,
}
impl Numbers {
    /// See `Facts::which`.
    fn which(self, m: &fs::Metadata) -> u64 {
        let birth = || m.created().ok()?.duration_since(std::time::UNIX_EPOCH).ok();
        match self {
            Self::Change => 0,
            Self::With(disk) => which_of(disk, m.ino()),
            Self::WithBirth => which_of(birth().map_or(0, |t| t.as_nanos() as u64), m.ino()),
        }
    }
}
fn ground_of(path: &Path) -> Ground {
    const PROC: i64 = 0x9fa0;
    const SYS: i64 = 0x6265_6572;
    const CGROUP: i64 = 0x0027_e0eb;
    const CGROUP_2: i64 = 0x6367_7270;
    const DEBUG: i64 = 0x6462_6720;
    const TRACE: i64 = 0x7472_6163;
    const EXT: i64 = 0xef53;
    const XFS: i64 = 0x5846_5342;
    const BTRFS: i64 = 0x9123_683e;
    const F2FS: i64 = 0xf2f5_2010;
    const ZFS: i64 = 0x2fc1_2fc1;
    const BCACHEFS: i64 = 0xca45_1a4e;
    const IN_MEMORY: i64 = 0x0102_1994;
    let mut about: libc::statfs = unsafe { core::mem::zeroed() };
    if again(|| unsafe { libc::statfs(name_for(path).as_ptr(), &mut about) }) != 0 {
        return Ground::default();
    }
    // The kernel has this as a number of 32 bits, which can come with a sign.
    let kind = about.f_type as i64 & 0xffff_ffff;
    let numbers = match kind {
        EXT => Numbers::With(unsafe { core::mem::transmute_copy::<_, u64>(&about.f_fsid) }),
        // most of these don't note when a file was made
        F2FS => uuid_of(path).map_or(Numbers::WithBirth, Numbers::With),
        XFS | BTRFS | ZFS | BCACHEFS | IN_MEMORY => Numbers::WithBirth,
        _ => Numbers::Change,
    };
    Ground { is_made_up: matches!(kind, PROC | SYS | CGROUP | CGROUP_2 | DEBUG | TRACE), numbers }
}
/// The name that a disk got when it was formatted.
fn uuid_of(path: &Path) -> Option<u64> {
    // whoever opens a pipe otherwise waits until somebody writes into it
    let there = fs::File::options().read(true).custom_flags(O_NONBLOCK).open(path).ok()?;
    let uuid =
        told_uuid(&there).or_else(|| noted_uuid(Path::new("/dev/disk/by-uuid"), there.metadata().ok()?.dev()))?;
    (uuid[1..] != [0; 16]).then(|| hash_leaf(&uuid, 0))
}
/// Its length and 16 bytes.
type Uuid = [u8; 17];
/// Linux itself says it since version 6.9.
fn told_uuid(there: &fs::File) -> Option<Uuid> {
    const GET_UUID: libc::c_ulong = 0x8011_1500;
    let mut answer = Uuid::default();
    (unsafe { libc::ioctl(there.as_raw_fd(), GET_UUID as _, answer.as_mut_ptr()) } == 0).then_some(answer)
}
/// What the system has noted when the disk came: links that are called like the disks and lead to them.
fn noted_uuid(links: &Path, disk: u64) -> Option<Uuid> {
    let leads_there = |x: &fs::DirEntry| fs::metadata(x.path()).is_ok_and(|m| m.rdev() == disk);
    let name = fs::read_dir(links).ok()?.flatten().find(leads_there)?.file_name();
    let digits = u128::from_str_radix(&name.to_str()?.replace('-', ""), 16).ok()?;
    let mut answer = [16; 17];
    answer[1..].copy_from_slice(&digits.to_be_bytes());
    Some(answer)
}
fn made_up(path: &Path) -> Error {
    Error::new(Errc::Unsupported, MADE_UP, path)
}

fn facts(m: &fs::Metadata, numbers: Numbers) -> Option<Facts> {
    let (attributes, folder) = (from_mode(m.mode())?, m.is_dir());
    Some(Facts {
        size: if folder { 0 } else { m.len() },
        modified: ticks(m.mtime(), m.mtime_nsec()),
        since: ticks(m.ctime(), m.ctime_nsec()),
        which: numbers.which(m),
        attributes,
        folder,
        go_inside: folder,
        link: false, // these go into the archive as what they are
    })
}
/// Of a file or folder, or of what a link leads to. If that is nothing, there is only the link.
pub fn facts_of(path: &Path) -> Result<Facts> {
    let leads_nowhere = |e: &std::io::Error| matches!(e.raw_os_error(), Some(ENOENT | ELOOP));
    let there = fs::metadata(path);
    let there = there.or_else(|e| if leads_nowhere(&e) { fs::symlink_metadata(path).map_err(|_| e) } else { Err(e) });
    let m = there.map_err(|e| error_of(e.raw_os_error().unwrap_or(EIO) as u32, path))?;
    from_mode(m.mode()).ok_or_else(|| no_file(path))?; // nobody has to know what a pipe or a device lies on
    let ground = ground_of(path);
    if ground.is_made_up {
        return Err(made_up(path));
    }
    facts(&m, ground.numbers).ok_or_else(|| no_file(path))
}
/// What a new file would replace, with its size and time.
pub fn in_the_way(path: &Path) -> Option<(u64, u64)> {
    fs::symlink_metadata(path).ok().map(|m| (m.len(), ticks(m.mtime(), m.mtime_nsec())))
}
/// The size of a file that stands there itself: no folder, no link to something else, and nothing like a pipe.
pub fn size_of_plain(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path).ok().filter(|m| m.is_file()).map(|m| m.len())
}
/// What stands there, link or not.
pub fn occupant(path: &Path) -> Option<Occupant> {
    let m = fs::symlink_metadata(path).ok()?;
    let modified = ticks(m.mtime(), m.mtime_nsec());
    Some(Occupant { which: Some((m.dev(), m.ino())), size: m.len(), modified })
}
/// Asks files that lie in the same folder what they are now, see the one for Windows.
pub struct Fresh;
impl Fresh {
    pub fn new(_folder: &Path) -> Self {
        Self
    }
    pub fn ask(&self, path: &Path) -> Result<Facts> {
        facts_of(path)
    }
    pub fn ask_quickly(&self, path: &Path) -> Option<Facts> {
        facts_of(path).ok()
    }
}
/// Calls f for all that is in a folder, until it returns false; also for what is there but cannot go into an archive, with the reason. An error if the folder cannot
/// be listed, or only in part.
pub fn list_folder(path: &Path, mut f: impl FnMut(OsString, Result<Facts>) -> bool) -> Result {
    let failed = |e: std::io::Error| error_of(e.raw_os_error().unwrap_or(EIO) as u32, path);
    let (numbers, mounted) = (ground_of(path).numbers, fs::metadata(path).ok().map(|m| m.dev()));
    for entry in fs::read_dir(path).map_err(failed)? {
        let entry = entry.map_err(failed)?;
        let own = || path.join(entry.file_name());
        let facts = match entry.metadata() {
            // whoever is in there already has named it, and has heard of it
            Ok(m) if m.is_dir() && ground_of(&own()).is_made_up => Err(made_up(&own())),
            Ok(m) => {
                // a single file can be of another disk as well
                let numbers = if Some(m.dev()) == mounted { numbers } else { Numbers::Change };
                facts(&m, numbers).ok_or_else(|| no_file(&own()))
            }
            Err(e) if e.kind() == ErrorKind::NotFound => continue, // it has just gone
            Err(e) => Err(error_of(e.raw_os_error().unwrap_or(EIO) as u32, &own())),
        };
        if !f(entry.file_name(), facts) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::attributes::{ARCHIVE, HAS_MODE};

    #[test]
    fn times() {
        assert_eq!((ticks(0, 0), ticks(-UNTIL_1970, 700)), (116_444_736_000_000_000, 7));
        for t in [0, 7, 116_444_736_000_000_123, 134_265_600_000_000_001] {
            let x = time_of(t);
            assert_eq!(ticks(x.tv_sec, x.tv_nsec), t);
        }
        assert_eq!(ticks(i64::MIN, 0), 0);
        assert!(now() > 134_000_000_000_000_000);
    }

    /// Whoever extracts a file without one does not make it older than Linux.
    #[test]
    fn a_date_that_nobody_knows() {
        let path = std::env::temp_dir().join(format!("furl-no-date-{}", std::process::id()));
        fs::write(&path, "x").unwrap();
        let date = || facts_of(&path).unwrap().modified;
        let before = date();
        File::open_to_change(&path, false).unwrap().set_modified(0).unwrap();
        set_folder_times(&path, 0).unwrap();
        assert_eq!(date(), before);
        set_folder_times(&path, 1).unwrap();
        assert_ne!(date(), before);
        fs::remove_file(&path).unwrap();
    }

    /// What Linux makes up is said, and never taken for empty files.
    #[test]
    fn no_files_on_any_disk() {
        for path in ["/proc", "/proc/version", "/sys"] {
            if Path::new(path).exists() {
                let e = facts_of(Path::new(path)).err().unwrap_or_else(|| panic!("{path} passes for a file or folder"));
                assert_eq!((e.code, &e.detail[..]), (Errc::Unsupported, MADE_UP), "{path}");
            }
        }
        let mut seen = 0;
        list_folder(Path::new("/"), |leaf, facts| {
            seen += u32::from(leaf == "proc" && facts.is_err_and(|e| e.detail == MADE_UP));
            true
        })
        .unwrap();
        assert_eq!(seen, u32::from(Path::new("/proc/version").exists()));
        assert!(facts_of(&std::env::temp_dir()).is_ok());
    }

    /// Whatever happens to a file, it stays the same one, and it is never another one, not even one with the same number on another disk.
    #[test]
    fn numbers_of_files() {
        let folder = std::env::temp_dir().join(format!("furl-numbers-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let about = |name: &str| fs::metadata(folder.join(name)).unwrap();
        fs::write(folder.join("other"), b"x").unwrap();
        for numbers in [Numbers::With(7), Numbers::WithBirth] {
            fs::write(folder.join("a"), b"x").unwrap();
            let before = numbers.which(&about("a"));
            assert!(before != 0 && before != numbers.which(&about("other")));
            fs::write(folder.join("a"), b"longer").unwrap();
            fs::File::options()
                .write(true)
                .open(folder.join("a"))
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH)
                .unwrap();
            fs::rename(folder.join("a"), folder.join("b")).unwrap();
            assert_eq!(numbers.which(&about("b")), before);
        }
        let m = about("other");
        assert_ne!(Numbers::With(7).which(&m), Numbers::With(8).which(&m));
        assert_eq!(
            (Numbers::Change.which(&m), Numbers::WithBirth.which(&m) != which_of(0, m.ino())),
            (0, m.created().is_ok())
        );
        fs::remove_dir_all(folder).unwrap();
    }

    /// Whoever wants to know what a pipe lies on must not wait until somebody writes into it.
    #[test]
    fn a_pipe_where_nobody_writes() {
        let path = std::env::temp_dir().join(format!("furl-pipe-{}", std::process::id()));
        assert_eq!(unsafe { mkfifo(name_for(&path).as_ptr(), 0o600) }, 0);
        let (tell, heard) = std::sync::mpsc::channel();
        let pipe = path.clone();
        std::thread::spawn(move || tell.send((uuid_of(&pipe), facts_of(&pipe).err().map(|e| e.code))));
        let answer = heard.recv_timeout(std::time::Duration::from_secs(20));
        fs::remove_file(&path).unwrap();
        assert_eq!(answer.expect("it waits").1, Some(Errc::Unsupported));
    }
    /// The name of a disk is the same one, whether Linux says it or the system has noted it.
    #[test]
    fn names_of_disks() {
        let links = std::env::temp_dir().join(format!("furl-disks-{}", std::process::id()));
        fs::create_dir_all(&links).unwrap();
        for (name, leads_to) in [
            ("1A2B-3C4D", "/dev/full"),
            ("00112233-4455-6677-8899-aabbccddeeff", "/dev/zero"),
            ("no-number", "/dev/null"),
            ("gone", "/dev/nobody"),
        ] {
            std::os::unix::fs::symlink(leads_to, links.join(name)).unwrap();
        }
        let noted = |of: &str| noted_uuid(&links, fs::metadata(of).unwrap().rdev());
        let want = [16, 0, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff];
        assert_eq!((noted("/dev/zero"), noted("/dev/null"), noted("/dev/random")), (Some(want), None, None));
        assert!(noted("/dev/full").is_some_and(|x| x[..13] == [16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert_eq!(noted_uuid(&links.join("none"), 0), None);
        fs::remove_dir_all(links).unwrap();
        // on a real one, if this PC says both
        let here = fs::File::open(std::env::temp_dir()).unwrap();
        let noted = noted_uuid(Path::new("/dev/disk/by-uuid"), here.metadata().unwrap().dev());
        if let (Some(told), Some(noted)) = (told_uuid(&here), noted) {
            assert_eq!(told, noted);
            println!("both say the same of a real disk");
        }
    }

    #[test]
    fn names_for_a_while() {
        let of = |name: &str| temporary_name(OsStr::new(name), ".1.tmp").map(|n| n.into_string().unwrap());
        assert_eq!(of("a.furl").unwrap(), "a.furl.1.tmp");
        assert_eq!(of(&"ä".repeat(127)).unwrap(), "ä".repeat(124) + ".1.tmp");
        assert_eq!(of(&"a".repeat(256)), None);
    }

    #[test]
    fn links_modes_and_locks() {
        use std::os::unix::fs::PermissionsExt;
        let folder = std::env::temp_dir().join(format!("furl-linux-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let at = |name: &str| folder.join(name);
        fs::write(at("a"), b"12").unwrap();
        let mode = |name: &str| fs::metadata(at(name)).unwrap().permissions().mode() & 0o777;
        for (given, allowed) in [(HAS_MODE | 0o100750 << 16, 0o750), (READ_ONLY, 0o444), (ARCHIVE, 0o644)] {
            fs::remove_file(at("a")).unwrap();
            fs::write(at("a"), b"12").unwrap();
            set_attributes(&at("a"), given);
            assert_eq!(mode("a"), allowed & !umask_here());
        }
        fs::set_permissions(at("a"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(facts_of(&at("a")).unwrap().attributes, ARCHIVE | HAS_MODE | 0o100755 << 16);
        fs::write(at("l"), b"in the way").unwrap();
        let link = |replace| make_link(b"a", &at("l"), Some(134_265_600_000_000_000), replace);
        assert_eq!(link(false).unwrap_err().code, Errc::AlreadyExists);
        assert_eq!(fs::read(at("l")).unwrap(), b"in the way");
        link(true).unwrap();
        let (link, mut target) = (File::open_link(&at("l")).unwrap(), [0; 9]);
        assert_eq!((link.read_at(0, &mut target).unwrap(), target[0]), (1, b'a'));
        assert_eq!(fs::read(at("l")).unwrap(), b"12");
        unsafe { mkfifo(name_for(&at("pipe")).as_ptr(), 0o600) };
        assert_eq!(File::open(&at("pipe")).err().unwrap().code, Errc::Unsupported);
        assert_eq!(File::open(&folder).err().unwrap().code, Errc::Unsupported);
        let mut seen = Vec::new();
        list_folder(&folder, |name, facts| {
            seen.push((name.into_string().unwrap(), facts.map(|f| (f.size, attributes::is_link(f.attributes))).ok()));
            true
        })
        .unwrap();
        seen.sort();
        let expected = [("a", Some((2, false))), ("l", Some((1, true))), ("pipe", None)];
        assert_eq!(seen, expected.map(|(name, x)| (name.to_string(), x)));

        let reader = File::open(&at("a")).unwrap();
        assert!(reader.held() && File::open(&at("a")).unwrap().held());
        assert!(File::open_to_change(&at("a"), true).is_err());
        let writer = File::open_to_change(&at("a"), false).unwrap();
        assert!(File::open_to_change(&at("a"), false).is_err() && File::open(&at("a")).unwrap().held());
        drop((reader, writer));
        let alone = File::open_to_change(&at("a"), true).unwrap();
        assert!(!File::open(&at("a")).unwrap().held() && File::open_to_replace(&at("a")).is_err());
        drop(alone);
        let old = File::open_to_replace(&at("a")).unwrap();
        assert!(File::open_to_replace(&at("a")).is_err() && File::open_to_change(&at("a"), false).is_err());
        assert_eq!((old.identity(), File::open(&at("a")).is_ok()), (identity(&at("a")), true));
        drop(old);
        // somebody opens it, and before he can say that it is his, another one has replaced it
        let opened = File::open_there(&at("a"), O_RDWR).unwrap();
        fs::write(at("new"), b"12").unwrap();
        rename(&name_for(&at("new")), &name_for(&at("a")), true).unwrap();
        assert!(opened.for_us_alone().is_err());
        assert!(File::open_to_change(&at("a"), false).is_ok(), "the new one is free");

        let (from, to) = (name_for(&at("a")), name_for(&at("b")));
        fs::write(at("b"), b"b").unwrap();
        fs::set_permissions(at("b"), fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(rename(&from, &to, false), Err(EEXIST as u32));
        rename(&from, &to, true).unwrap();
        assert_eq!((fs::read(at("b")).unwrap(), mode("b")), (b"12".to_vec(), 0o600));
        assert!(in_the_way(&at("l")).is_some() && in_the_way(&at("a")).is_none(), "a link that leads nowhere");
        assert!(facts_of(&at("l")).is_ok_and(|f| attributes::is_link(f.attributes)) && facts_of(&at("a")).is_err());
        fs::remove_dir_all(folder).unwrap();
    }
}
