//! Files and folders through the Win32 API: positional reads and writes from many threads, long paths, times.
pub mod drives;
mod fresh;
mod mapping;
mod names;
mod past_the_cache;
mod volumes;

use core::ffi::c_void;
use core::ptr::{from_ref, null, null_mut};
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY, FILE_ALLOCATED_RANGE_BUFFER, FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_QUERY_ALLOCATED_RANGES,
    FSCTL_SET_SPARSE, GET_LENGTH_INFORMATION, IOCTL_DISK_GET_DRIVE_GEOMETRY, IOCTL_DISK_GET_LENGTH_INFO,
};
use windows_sys::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, ReleaseMutex, Sleep, WaitForSingleObject};

pub use fresh::Fresh;
pub use mapping::{Mapping, View, load_soon};
pub use names::{
    CASE_MATTERS, Name, archive_name, disk_name, key_of, key_of_path, name_for, name_for_others, name_from_outside,
    name_length, pattern_for, shown_path, text_from_outside, usual_path, without_case,
};
pub use past_the_cache::past_the_cache;
pub use volumes::{Place, name_of_volume, paths_of, places_of, volume_with, volumes};

use super::scan::Facts;
use super::{Disk, MadeUp, Occupant, Sector, error_of, is_only_a, of_a_link, refused};
use crate::archive::attributes::{ARCHIVE, HIDDEN, READ_ONLY, SYSTEM};
use crate::base::heap::Roomy;
use crate::{Errc, Result};

pub const WRITE_FAULT: u32 = ERROR_WRITE_FAULT;
pub const END_OF_FILE: u32 = ERROR_HANDLE_EOF;
/// What it says of files that somebody else has open.
pub const IN_USE: [u32; 2] = [ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION];
pub const NAME_TOO_LONG: u32 = ERROR_FILENAME_EXCED_RANGE;
pub const NO_SUCH_NAME: u32 = ERROR_INVALID_NAME;
pub const NO_SUCH_FOLDER: u32 = ERROR_PATH_NOT_FOUND;
/// For something that is damaged in a file that is no file of the system. A refusal like that of a disk, see `is_refusal`.
pub const DAMAGED: u32 = ERROR_FILE_CORRUPT;
pub const NOT_A_NAME: &str = "Windows doesn't allow this file name.";
/// Whether links can be made of what archives say about them. Here only administrators may do that.
pub const HAS_LINKS: bool = false;
/// Folders have sizes and dates of their own for the files in them. They only follow when a file is closed, and only under the name by which it was open: not under its other names (hard links).
pub const LISTINGS_LAG: bool = true;
/// Whether files have the modes that TAR archives and others tell.
pub const HAS_MODES: bool = false;

pub fn classify(e: u32) -> Errc {
    match e {
        ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND | ERROR_INVALID_NAME | ERROR_BAD_NETPATH | ERROR_BAD_NET_NAME => {
            Errc::NotFound
        }
        ERROR_ACCESS_DENIED
        | ERROR_SHARING_VIOLATION
        | ERROR_LOCK_VIOLATION
        | ERROR_WRITE_PROTECT
        | ERROR_VIRUS_INFECTED => Errc::AccessDenied,
        ERROR_FILE_EXISTS | ERROR_ALREADY_EXISTS => Errc::AlreadyExists,
        ERROR_DISK_FULL | ERROR_HANDLE_DISK_FULL | ERROR_DISK_QUOTA_EXCEEDED => Errc::DiskFull,
        ERROR_NOT_ENOUGH_MEMORY | ERROR_OUTOFMEMORY | ERROR_COMMITMENT_LIMIT => Errc::OutOfMemory,
        _ => Errc::Io,
    }
}
/// Whether a disk says with this that it cannot read a place, which need not go for others.
pub fn is_refusal(e: u32) -> bool {
    matches!(
        e,
        ERROR_CRC
            | ERROR_SECTOR_NOT_FOUND
            | ERROR_READ_FAULT
            | ERROR_GEN_FAILURE
            | ERROR_SEM_TIMEOUT
            | ERROR_DATA_CHECKSUM_ERROR
            | ERROR_DEVICE_HARDWARE_ERROR
            | ERROR_IO_DEVICE
            | ERROR_FILE_CORRUPT
            | ERROR_DISK_CORRUPT
    )
}
/// Of the last call of a Windows function by this thread.
pub fn last_code() -> u32 {
    unsafe { GetLastError() }
}
/// The same as an error that concerns this path.
fn last_error(path: &Path) -> crate::Error {
    error_of(last_code(), path)
}
fn filetime(t: u64) -> FILETIME {
    FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 }
}
fn ticks(t: FILETIME) -> u64 {
    u64::from(t.dwHighDateTime) << 32 | u64::from(t.dwLowDateTime)
}
/// Where to read or write.
fn at(offset: u64, event: HANDLE) -> OVERLAPPED {
    let place = OVERLAPPED_0_0 { Offset: offset as u32, OffsetHigh: (offset >> 32) as u32 };
    OVERLAPPED { Anonymous: OVERLAPPED_0 { Anonymous: place }, hEvent: event, ..Default::default() }
}
/// Most bytes for one call.
const MOST: usize = 1 << 30;

pub struct File {
    /// Or what it is made of, if it is made up.
    handle: core::result::Result<OwnedHandle, Arc<dyn MadeUp>>,
    path: PathBuf,
    /// A second handle through which several threads can read at the same time, opened when the first one asks.
    together: OnceLock<Option<OwnedHandle>>,
}
impl File {
    const ALL: FILE_SHARE_MODE = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

    /// Null if it does not work.
    fn open_handle(name: &[u16], access: u32, share: u32, how: u32, flags: u32) -> Option<OwnedHandle> {
        debug_assert_eq!(name.last(), Some(&0));
        let h = unsafe { CreateFileW(name.as_ptr(), access, share, null(), how, flags, null_mut()) };
        if h == INVALID_HANDLE_VALUE { None } else { Some(unsafe { OwnedHandle::from_raw_handle(h) }) }
    }
    pub(super) fn open_here(path: &Path) -> Result<Self> {
        Self::open_shared(path, Self::ALL)
    }
    /// Nobody else can change the file while it is open; fails if somebody could at the moment.
    pub fn open_still(path: &Path) -> Result<Self> {
        Self::open_shared(path, FILE_SHARE_READ | FILE_SHARE_DELETE)
    }
    /// Links to files are not told from what they lead to.
    pub fn open_link(path: &Path) -> Result<Self> {
        Self::open_here(path)
    }
    /// For an archive: as long as this file is open nobody moves things around in it. The way it is opened sees to that.
    pub fn held(&self) -> bool {
        true
    }
    pub(super) fn change_here(path: &Path, alone: bool) -> Result<Self> {
        let (access, share) = (GENERIC_READ | GENERIC_WRITE, if alone { 0 } else { FILE_SHARE_READ });
        let h = Self::open_handle(&name_for(path), access, share, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL);
        let handle = h.ok_or_else(|| last_error(path))?;
        let file = Self { handle: Ok(handle), path: path.to_path_buf(), together: OnceLock::new() };
        file.lock()?;
        Ok(file)
    }
    /// For a file that another one is going to replace. As long as this one is open nobody can open it like this once more, or to change it. Everybody can read it.
    pub fn open_to_replace(path: &Path) -> Result<Self> {
        let file = Self::open_here(path)?;
        if file.lock()? {
            return Ok(file);
        }
        // Without locks the way it is opened has to keep others away. That goes for programs as well that let nobody write while they read, so it is only for such disks.
        // Whoever must not write to the file has to do without.
        match Self::change_here(path, false) {
            Err(e) if e.os_code != ERROR_SHARING_VIOLATION => Ok(file),
            done => done,
        }
    }
    /// Locks a byte far behind the end, where it is in nobody's way. Fails if somebody else has done so. False if this disk has no locks.
    fn lock(&self) -> Result<bool> {
        if is_only_a(Disk::Poor) {
            return Ok(false);
        }
        let (how, mut place) = (LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY, at(1 << 62, null_mut()));
        let done = unsafe { LockFileEx(self.raw(), how, 0, 1, 0, &mut place) } != 0;
        if !done && last_code() == ERROR_LOCK_VIOLATION {
            return Err(error_of(IN_USE[0], &self.path));
        }
        Ok(done)
    }
    /// Which file this is, whatever has its name by now. None if it is made up.
    pub fn identity(&self) -> Option<Identity> {
        self.handle.as_ref().ok().map(|h| id_of(h.as_raw_handle(), &self.path))
    }
    /// Linux needs something that lasts longer than the file is open. Here nobody can replace a file while somebody else has it open to do the same.
    pub fn claim(&self) {}
    fn open_shared(path: &Path, share: u32) -> Result<Self> {
        let h = Self::open_handle(&name_for(path), GENERIC_READ, share, OPEN_EXISTING, FILE_FLAG_SEQUENTIAL_SCAN);
        let handle = h.ok_or_else(|| last_error(path))?;
        Ok(Self { handle: Ok(handle), path: path.to_path_buf(), together: OnceLock::new() })
    }
    /// Fails with `Errc::AlreadyExists` unless `replace`.
    pub fn create(path: &Path, replace: bool) -> Result<Self> {
        let name = name_for(path);
        // all that needs memory comes first: a file that has just been made must not stay behind when there is none left
        let (path, together) = (path.to_path_buf(), OnceLock::new());
        let access = GENERIC_READ | GENERIC_WRITE | DELETE;
        let make = || Self::open_handle(&name, access, FILE_SHARE_READ, CREATE_NEW, FILE_ATTRIBUTE_NORMAL);
        let mut handle = make();
        if handle.is_none() && replace && unsafe { GetLastError() } == ERROR_FILE_EXISTS {
            // The old file goes as a whole instead of being overwritten: it may be a link, or have other names elsewhere.
            unsafe {
                let old = GetFileAttributesW(name.as_ptr());
                if old != INVALID_FILE_ATTRIBUTES
                    && old & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY) == FILE_ATTRIBUTE_READONLY
                {
                    SetFileAttributesW(name.as_ptr(), FILE_ATTRIBUTE_NORMAL);
                }
                if DeleteFileW(name.as_ptr()) == 0 {
                    return Err(last_error(&path));
                }
            }
            handle = make();
        }
        match handle {
            Some(handle) => Ok(Self { handle: Ok(handle), path, together }),
            None => Err(last_error(&path)),
        }
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// `path`: what messages call it.
    pub fn made_up(made: Arc<dyn MadeUp>, path: &Path) -> Self {
        Self { handle: Err(made), path: path.to_path_buf(), together: OnceLock::new() }
    }
    /// What it is made of, if it is made up.
    pub(super) fn made(&self) -> Option<&Arc<dyn MadeUp>> {
        self.handle.as_ref().err()
    }
    /// Null if it is made up: then nothing works that Windows would have to do.
    fn raw(&self) -> HANDLE {
        self.handle.as_ref().map_or(null_mut(), |h| h.as_raw_handle())
    }
    pub fn size(&self) -> Result<u64> {
        if let Err(made) = &self.handle {
            return Ok(made.size());
        }
        let mut n = 0;
        if unsafe { GetFileSizeEx(self.raw(), &mut n) } == 0 {
            return Err(last_error(&self.path));
        }
        Ok(n as u64)
    }

    /// Can be called by several threads at once, like all that follows. Returns fewer bytes only at the end of the file.
    pub fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        if let Err(made) = &self.handle {
            return made.read_at(offset, to);
        }
        if let Some(code) = refused::refuses(&self.path, offset, to.len()) {
            return Err(error_of(code, &self.path));
        }
        let mut done = 0;
        while done < to.len() {
            let (rest, mut got) = (&mut to[done..], 0);
            let mut place = at(offset + done as u64, null_mut());
            let n = rest.len().min(MOST) as u32;
            if unsafe { ReadFile(self.raw(), rest.as_mut_ptr(), n, &mut got, &mut place) } == 0 {
                let e = unsafe { GetLastError() };
                if e == ERROR_HANDLE_EOF {
                    break;
                }
                return Err(error_of(e, &self.path));
            }
            if got == 0 {
                break;
            }
            done += got as usize;
        }
        Ok(done)
    }
    /// Reads while other threads read the same file: with `read_at()` they would have to take turns. Nothing if nobody can do that here; fewer bytes only at
    /// the end of the file. An error is what Windows says.
    pub(super) fn read_beside_others(&self, offset: u64, to: &mut [u8]) -> Option<core::result::Result<usize, u32>> {
        let file = self.parallel()?;
        if let Some(code) = refused::refuses(&self.path, offset, to.len()) {
            return Some(Err(code));
        }
        read_overlapped(file, offset, to)
    }
    /// Whether the disk itself can read a sector, which begins at a multiple of its size. Nothing if nobody can ask for that here.
    pub(super) fn read_past_the_cache(&self, offset: u64, to: &mut Sector) -> Option<bool> {
        self.handle.as_ref().ok()?;
        let how = FILE_FLAG_NO_BUFFERING;
        let file = Self::open_handle(&name_for(&self.path), GENERIC_READ, Self::ALL, OPEN_EXISTING, how)?;
        let (n, mut got, mut place) = (Sector::SIZE as u32, 0, at(offset, null_mut()));
        Some(unsafe { ReadFile(file.as_raw_handle(), to.0.as_mut_ptr(), n, &mut got, &mut place) } != 0 && got != 0)
    }
    /// For `PastTheCache`.
    fn open_past_the_cache(path: &Path) -> Result<OwnedHandle> {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let h = Self::open_handle(&name_for(path), GENERIC_READ, share, OPEN_EXISTING, FILE_FLAG_NO_BUFFERING);
        h.ok_or_else(|| last_error(path))
    }
    fn parallel(&self) -> Option<&OwnedHandle> {
        let open = || {
            self.handle.as_ref().ok()?;
            // By its name, like any other program would. Some drivers get rarer ways wrong.
            let flags = FILE_FLAG_OVERLAPPED | FILE_FLAG_SEQUENTIAL_SCAN;
            let other = Self::open_handle(&name_for(&self.path), GENERIC_READ, Self::ALL, OPEN_EXISTING, flags)?;
            // Somebody may have put another file in its place, which only a number can rule out.
            let mine = id_of(self.raw(), &self.path);
            let is_same = matches!(mine, Identity::Number(..)) && mine == id_of(other.as_raw_handle(), &self.path);
            is_same.then_some(other)
        };
        self.together.get_or_init(open).as_ref()
    }
    pub fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        if let Some(made) = self.made() {
            return made.write_at(offset, from);
        }
        let mut done = 0;
        while done < from.len() {
            let (rest, mut put) = (&from[done..], 0);
            let mut place = at(offset + done as u64, null_mut());
            let n = rest.len().min(MOST) as u32;
            if unsafe { WriteFile(self.raw(), rest.as_ptr(), n, &mut put, &mut place) } == 0 {
                return Err(last_error(&self.path));
            }
            if put == 0 {
                return Err(error_of(WRITE_FAULT, &self.path)); // or this would go on for ever
            }
            done += put as usize;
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
        if unsafe { FlushFileBuffers(self.raw()) } == 0 { Err(last_error(&self.path)) } else { Ok(()) }
    }
    fn set<T>(&self, what: FILE_INFO_BY_HANDLE_CLASS, info: &T) -> Result {
        let (info, size) = (from_ref(info).cast::<c_void>(), size_of::<T>() as u32);
        if unsafe { SetFileInformationByHandle(self.raw(), what, info, size) } == 0 {
            return Err(last_error(&self.path));
        }
        Ok(())
    }
    pub fn set_size(&self, n: u64) -> Result {
        if let Some(made) = self.made() {
            return made.set_size(n);
        }
        self.set(FileEndOfFileInfo, &FILE_END_OF_FILE_INFO { EndOfFile: n as i64 })
    }
    /// Marks the file for deletion when it is closed.
    pub fn discard(&self) {
        let _ = self.set(FileDispositionInfo, &FILE_DISPOSITION_INFO { DeleteFile: 1 });
    }
    /// Takes the name of another file, and its place, in one step: also if that one is read-only, or if somebody has it open who allows others to
    /// delete it. For files made by `create()`. False if this disk does not know how; then nothing has happened.
    pub fn take_place_of(&self, name: &Name) -> bool {
        self.handle.as_ref().is_ok_and(|h| swap(h, name, true).is_ok())
    }
    /// Asks the file system or the driver of a volume.
    fn control<T, R: Default + Clone>(&self, code: u32, ask: &T, answer: &mut [R]) -> Option<usize> {
        let (mut got, size) = (0, size_of_val(answer) as u32);
        let (ask, n) = (from_ref(ask).cast::<c_void>(), size_of::<T>() as u32);
        let good = unsafe {
            DeviceIoControl(self.raw(), code, ask, n, answer.as_mut_ptr().cast(), size, &mut got, null_mut()) != 0
                || GetLastError() == ERROR_MORE_DATA
        };
        good.then(|| got as usize / size_of::<R>().max(1))
    }
    /// The stretches for which something is stored, all others are zeros: offsets and sizes. None if nobody can tell.
    pub fn stored(&self) -> Option<Vec<(u64, u64)>> {
        let (size, mut at, mut all) = (self.size().ok()? as i64, 0, Vec::new());
        while at < size {
            let ask = FILE_ALLOCATED_RANGE_BUFFER { FileOffset: at, Length: size - at };
            let mut some = [FILE_ALLOCATED_RANGE_BUFFER::default(); 512];
            let n = self.control(FSCTL_QUERY_ALLOCATED_RANGES, &ask, &mut some)?;
            for x in &some[..n] {
                all.add((x.FileOffset as u64, x.Length as u64));
            }
            let Some(last) = some[..n].last().filter(|_| n == some.len()) else { break };
            at = last.FileOffset + last.Length;
        }
        Some(all)
    }
    /// What nobody writes to takes no room on the disk. If the disk cannot do that, it takes some.
    pub fn set_sparse(&self) {
        let yes = 1u8;
        let _ = self.control::<_, u8>(FSCTL_SET_SPARSE, &yes, &mut []);
    }
    /// Lets somebody read a volume to its very end. It does no harm if that does not work.
    pub fn allow_all_of_volume(&self) {
        let _ = self.control::<_, u8>(FSCTL_ALLOW_EXTENDED_DASD_IO, &0u8, &mut []);
    }
    /// Of a volume: all its bytes, and those of a sector.
    pub fn size_of_volume(&self) -> Result<(u64, u32)> {
        let mut size = [GET_LENGTH_INFORMATION::default()];
        let mut shape = [DISK_GEOMETRY::default()];
        if self.control(IOCTL_DISK_GET_LENGTH_INFO, &0u8, &mut size) != Some(1)
            || self.control(IOCTL_DISK_GET_DRIVE_GEOMETRY, &0u8, &mut shape) != Some(1)
        {
            return Err(last_error(&self.path));
        }
        Ok((size[0].Length as u64, shape[0].BytesPerSector))
    }
    pub fn set_modified(&self, t: u64) -> Result {
        if unsafe { SetFileTime(self.raw(), null(), null(), &filetime(t)) } == 0 {
            return Err(last_error(&self.path));
        }
        Ok(())
    }
}

/// There can be as many as anybody wants.
pub fn allow_many_files() {}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Identity {
    /// Which disk, and which file there.
    Number(u64, [u8; 16]),
    /// Where the path leads in the end. Memory cards and many network drives have no numbers that one can rely on: two files may have the same one, and then one of them would be missing from an archive.
    Place(PathBuf),
}
/// `path`: what it was opened with, for disks that do not even say where it is.
fn id_of(h: HANDLE, path: &Path) -> Identity {
    let mut id = FILE_ID_INFO::default();
    let size = size_of::<FILE_ID_INFO>() as u32;
    if !is_only_a(Disk::Poor) && unsafe { GetFileInformationByHandleEx(h, FileIdInfo, (&raw mut id).cast(), size) } != 0
    {
        return Identity::Number(id.VolumeSerialNumber, id.FileId.Identifier);
    }
    let place = final_path(h).or_else(|| std::path::absolute(path).ok());
    Identity::Place(place.unwrap_or_else(|| path.into()))
}
fn final_path(h: HANDLE) -> Option<PathBuf> {
    final_path_as(h, VOLUME_NAME_DOS)
}
/// `how`: whether it begins with a letter, or with the name that Windows itself has for the volume.
fn final_path_as(h: HANDLE, how: u32) -> Option<PathBuf> {
    let mut room = vec![0u16; 512];
    loop {
        let n = unsafe { GetFinalPathNameByHandleW(h, room.as_mut_ptr(), room.len() as u32, how) } as usize;
        match n {
            0 => return None,
            n if n < room.len() => return Some(OsString::from_wide(&room[..n]).into()),
            n => room.resize(n + 1, 0),
        }
    }
}
/// What tells a file or folder from all others, whatever it is called. None if the path leads nowhere.
pub fn identity(path: &Path) -> Option<Identity> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS;
    File::open_handle(&name_for(path), 0, File::ALL, OPEN_EXISTING, flags).map(|h| id_of(h.as_raw_handle(), path))
}

/// Whether this file has more than one name on its disk. If nobody can tell, it may.
pub fn has_other_names(path: &Path) -> bool {
    let mut d = BY_HANDLE_FILE_INFORMATION::default();
    let h = File::open_handle(&name_for(path), 0, File::ALL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    let known = h.is_some_and(|h| unsafe { GetFileInformationByHandle(h.as_raw_handle(), &mut d) } != 0);
    !known || d.nNumberOfLinks > 1
}

/// Reads through a handle that was opened for overlapped operations. Nothing if there is no memory for that; fewer bytes only at the end of
/// the file. An error is what Windows says.
fn read_overlapped(file: &OwnedHandle, offset: u64, to: &mut [u8]) -> Option<core::result::Result<usize, u32>> {
    thread_local!(static EVENT: Option<OwnedHandle> = {
        let h = unsafe { CreateEventW(null(), 1, 0, null()) };
        if h.is_null() { None } else { Some(unsafe { OwnedHandle::from_raw_handle(h) }) }
    });
    let event = EVENT.with(|e| e.as_ref().map(|e| e.as_raw_handle()))?;
    let file = file.as_raw_handle();
    let mut done = 0;
    while done < to.len() {
        let (rest, mut got) = (&mut to[done..], 0);
        let mut place = at(offset + done as u64, event);
        let n = rest.len().min(MOST) as u32;
        unsafe {
            let begun =
                ReadFile(file, rest.as_mut_ptr(), n, null_mut(), &mut place) != 0 || GetLastError() == ERROR_IO_PENDING;
            if !begun || GetOverlappedResult(file, &place, &mut got, 1) == 0 {
                match GetLastError() {
                    ERROR_HANDLE_EOF => break,
                    e => return Some(Err(e)),
                }
            }
        }
        if got == 0 {
            break;
        }
        done += got as usize;
    }
    Some(Ok(done))
}

/// Of a file as well.
pub fn set_folder_times(path: &Path, modified: u64) -> Result {
    let h =
        File::open_handle(&name_for(path), FILE_WRITE_ATTRIBUTES, File::ALL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    let h = h.ok_or_else(|| last_error(path))?;
    if unsafe { SetFileTime(h.as_raw_handle(), null(), null(), &filetime(modified)) } == 0 {
        return Err(last_error(path));
    }
    Ok(())
}

/// What Furl keeps of them: read-only, hidden, system. Nobody minds if that does not work.
pub fn set_attributes(path: &Path, attributes: u32) {
    const KEEP: u32 = READ_ONLY | HIDDEN | SYSTEM;
    if attributes & KEEP != 0 {
        unsafe { SetFileAttributesW(name_for(path).as_ptr(), attributes & (KEEP | ARCHIVE)) };
    }
}
/// The same for a file that was there before, which may have some that it should not have.
pub fn change_attributes(path: &Path, attributes: u32) {
    const KEEP: u32 = READ_ONLY | HIDDEN | SYSTEM;
    let Ok(facts) = own_facts_of(path) else { return };
    let wanted = facts.attributes & !KEEP | attributes & KEEP;
    if wanted != facts.attributes {
        unsafe { SetFileAttributesW(name_for(path).as_ptr(), wanted) };
    }
}
/// Makes a link.
pub fn make_link(_target: &[u8], path: &Path, _modified: Option<u64>, _replace: bool) -> Result {
    Err(crate::Error::new(Errc::Unsupported, "Links are not extracted.", path))
}
/// False if there is something already.
pub fn create_folder(name: &Name) -> core::result::Result<bool, u32> {
    if unsafe { CreateDirectoryW(name.as_ptr(), null()) } != 0 {
        return Ok(true);
    }
    match last_code() {
        ERROR_ALREADY_EXISTS => Ok(false),
        e => Err(e),
    }
}

/// A name for the time until a file is complete: that of the target with something else at the end. None if the target's own is too long.
pub fn temporary_name(target: &OsStr, end: &str) -> Option<OsString> {
    const LONGEST: usize = 255; // name that disks take
    let mut name: Vec<u16> = target.encode_wide().collect();
    if name.len() > LONGEST {
        return None;
    }
    name.truncate(LONGEST - end.len());
    let mut leaf = OsString::from_wide(&name);
    leaf.push(end);
    Some(leaf)
}
/// In one step that nothing can come between. What has the name already is replaced or, unless `replace`, an error.
pub fn rename(from: &Name, to: &Name, replace: bool) -> core::result::Result<(), u32> {
    patiently(to, || move_file(from, to, if replace { MOVEFILE_REPLACE_EXISTING } else { 0 }))
}
fn move_file(from: &Name, to: &Name, how: u32) -> core::result::Result<(), u32> {
    match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), how) } {
        0 => Err(last_code()),
        _ => Ok(()),
    }
}
/// Of all copies of Furl on this PC only one at a time replaces an archive. That takes a moment, so one for all archives will do, whatever paths lead to them.
pub struct Turn(Option<OwnedHandle>);
impl Turn {
    /// Goes on without it if somebody else has made it who lets nobody use it, or keeps it for too long.
    pub fn take() -> Self {
        let name: Vec<u16> = "Global\\Furl replaces an archive\0".encode_utf16().collect();
        let h = unsafe { CreateMutexW(null(), 0, name.as_ptr()) };
        if h.is_null() {
            return Self(None);
        }
        let mutex = unsafe { OwnedHandle::from_raw_handle(h) };
        let got = unsafe { WaitForSingleObject(mutex.as_raw_handle(), 5000) };
        // one that has crashed leaves it behind as abandoned
        Self(matches!(got, WAIT_OBJECT_0 | WAIT_ABANDONED).then_some(mutex))
    }
}
impl Drop for Turn {
    fn drop(&mut self) {
        if let Some(mutex) = &self.0 {
            unsafe { ReleaseMutex(mutex.as_raw_handle()) };
        }
    }
}
/// One attempt to replace a file that is there. `open`: in the way that also works while somebody has it open who allows others to delete it, like Furl itself. Not every disk knows how.
pub fn replace(from: &Name, to: &Name, open: bool) -> core::result::Result<(), u32> {
    if open { swap_closed(from, to, false) } else { move_file(from, to, MOVEFILE_REPLACE_EXISTING) }
}
/// Tries for a while to give a file the name of another one.
pub fn patiently(to: &Name, mut act: impl FnMut() -> core::result::Result<(), u32>) -> core::result::Result<(), u32> {
    // Virus scanners and backup programs look at files that have just been written, and as long as they do nobody can
    // replace them. That is over in a moment.
    let old = unsafe { GetFileAttributesW(to.as_ptr()) };
    let locked = old != INVALID_FILE_ATTRIBUTES && old & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY) != 0;
    let mut wait = 1;
    while let Err(e) = act() {
        if locked || !matches!(e, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION) {
            return Err(e);
        }
        if wait > 1024 {
            // "access denied" is all one learns here, whatever the reason
            let opened = File::open_handle(to, DELETE, File::ALL, OPEN_EXISTING, 0);
            return Err(if opened.is_none() { last_code() } else { e });
        }
        unsafe { Sleep(wait) };
        wait *= 2;
    }
    Ok(())
}
pub fn delete(name: &Name) {
    unsafe { DeleteFileW(name.as_ptr()) };
}
/// The same for a file that is closed.
pub fn take_place_of(from: &Name, to: &Name) -> bool {
    swap_closed(from, to, true).is_ok()
}
fn swap_closed(from: &Name, to: &Name, read_only: bool) -> core::result::Result<(), u32> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let file = File::open_handle(from, DELETE, File::ALL, OPEN_EXISTING, flags).ok_or_else(last_code)?;
    swap(&file, to, read_only)
}
/// `read_only`: also if the old one is that.
fn swap(file: &OwnedHandle, name: &Name, read_only: bool) -> core::result::Result<(), u32> {
    let how = 1 | 2 | if read_only { 0x40 } else { 0 }; // replace, as in POSIX
    let text = &name[..name.len() - 1];
    let head = core::mem::offset_of!(FILE_RENAME_INFO, FileName);
    // as many numbers of 8 bytes as it takes, for the alignment
    let mut room =
        vec![0u64; (head + size_of_val(name.as_slice())).div_ceil(8).max(size_of::<FILE_RENAME_INFO>().div_ceil(8))];
    let size = size_of_val(&room[..]) as u32;
    let info = room.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    unsafe {
        (*info).Anonymous.Flags = how;
        (*info).FileNameLength = size_of_val(text) as u32;
        let to = info.cast::<u8>().add(head).cast::<u16>();
        core::ptr::copy_nonoverlapping(text.as_ptr(), to, text.len());
        match SetFileInformationByHandle(file.as_raw_handle(), FileRenameInfoEx, info.cast(), size) {
            0 => Err(last_code()),
            _ => Ok(()),
        }
    }
}
/// Nothing can take the place of a file that is read-only. Returns what it had, if that is so.
pub fn unlock(name: &Name) -> Option<u32> {
    let old = unsafe { GetFileAttributesW(name.as_ptr()) };
    if old == INVALID_FILE_ATTRIBUTES
        || old & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY) != FILE_ATTRIBUTE_READONLY
    {
        return None;
    }
    let rest = old & !FILE_ATTRIBUTE_READONLY;
    unsafe { SetFileAttributesW(name.as_ptr(), if rest != 0 { rest } else { FILE_ATTRIBUTE_NORMAL }) };
    Some(old)
}
pub fn lock_again(name: &Name, attributes: u32) {
    unsafe { SetFileAttributesW(name.as_ptr(), attributes) };
}
/// Whether another file can take the place of this one, and how large it is. If somebody has it open that is better known before all the work than
/// after it.
pub fn can_be_replaced(path: &Path) -> Result<u64> {
    // links are replaced themselves, not what they lead to
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let access = DELETE | FILE_READ_ATTRIBUTES;
    let file = File::open_handle(&name_for(path), access, File::ALL, OPEN_EXISTING, flags);
    let file = file.ok_or_else(|| last_error(path))?;
    let mut facts = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut facts) } == 0 {
        return Err(last_error(path));
    }
    if facts.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
        return Err(error_of(ERROR_ALREADY_EXISTS, path));
    }
    Ok(joined(facts.nFileSizeHigh, facts.nFileSizeLow))
}

fn mark_of(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    s.into()
}
pub(super) fn web_mark_here(path: &Path) -> Vec<u8> {
    const MOST: usize = 4096;
    let Ok(stream) = File::open(&mark_of(path)) else { return Vec::new() };
    let mut text = vec![0; MOST];
    let n = stream.read_at(0, &mut text);
    text.truncate(*n.as_ref().unwrap_or(&0));
    // 3 is the internet, 4 are untrusted sites. The mark also holds the address the file came from, which others choose:
    // one that is very long must not make the mark disappear, so then the zone goes on alone.
    let whole = n.is_ok_and(|n| n < MOST);
    let says = |what: &str| text.windows(what.len()).any(|x| x == what.as_bytes());
    let zone = if says("ZoneId=4") {
        4
    } else if says("ZoneId=3") || !whole {
        3
    } else {
        return Vec::new();
    };
    if whole { text } else { format!("[ZoneTransfer]\r\nZoneId={zone}\r\n").into_bytes() }
}
/// Does nothing when the mark is empty or the disk has no place for it.
pub fn set_web_mark(path: &Path, mark: &[u8]) {
    if !mark.is_empty()
        && let Ok(stream) = File::create(&mark_of(path), true)
    {
        let _ = stream.write_at(0, mark);
    }
}

// ---- what is on the disk

/// The time as archives want it.
pub fn now() -> u64 {
    let mut t = Default::default();
    unsafe { GetSystemTimePreciseAsFileTime(&mut t) };
    ticks(t)
}
const fn joined(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}
/// Of a file or folder, or of what a link leads to.
pub fn facts_of(path: &Path) -> Result<Facts> {
    let facts = own_facts_of(path)?;
    // of a link Windows says that it has no content
    if facts.attributes & FILE_ATTRIBUTE_REPARSE_POINT == 0 {
        return Ok(facts);
    }
    match behind(path) {
        Err(_) if !is_link_here(path) => Ok(facts), // a file in the cloud, for example
        behind => behind,
    }
}
/// What stands where a link leads to.
fn behind(path: &Path) -> Result<Facts> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS;
    let h = File::open_handle(&name_for(path), FILE_READ_ATTRIBUTES, File::ALL, OPEN_EXISTING, flags)
        .ok_or_else(|| of_a_link(last_error(path)))?;
    let mut d = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(h.as_raw_handle(), &mut d) } == 0 {
        return Err(last_error(path));
    }
    let folder = d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    Ok(Facts {
        size: if folder { 0 } else { joined(d.nFileSizeHigh, d.nFileSizeLow) },
        modified: ticks(d.ftLastWriteTime),
        since: ticks(d.ftCreationTime),
        which: 0, // only `Fresh` asks for that
        attributes: d.dwFileAttributes,
        folder,
        go_inside: folder,
        link: false,
    })
}
/// Many files have a reparse point and are none: in the cloud, or on a volume with deduplication.
fn leads_elsewhere(tag: u32) -> bool {
    const NAME_SURROGATE: u32 = 0x2000_0000;
    tag & NAME_SURROGATE != 0
}
fn is_link_here(path: &Path) -> bool {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let h = File::open_handle(&name_for(path), FILE_READ_ATTRIBUTES, File::ALL, OPEN_EXISTING, flags);
    h.is_none_or(|h| {
        let mut d = FILE_ATTRIBUTE_TAG_INFO::default();
        let size = size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32;
        let class = FileAttributeTagInfo;
        let good = unsafe { GetFileInformationByHandleEx(h.as_raw_handle(), class, (&raw mut d).cast(), size) } != 0;
        !good || leads_elsewhere(d.ReparseTag)
    })
}
/// Of what stands there itself, link or not.
fn own_facts_of(path: &Path) -> Result<Facts> {
    let mut d = WIN32_FILE_ATTRIBUTE_DATA::default();
    if unsafe { GetFileAttributesExW(name_for(path).as_ptr(), GetFileExInfoStandard, (&raw mut d).cast()) } == 0 {
        return Err(last_error(path));
    }
    let folder = d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
    Ok(Facts {
        size: if folder { 0 } else { joined(d.nFileSizeHigh, d.nFileSizeLow) },
        modified: ticks(d.ftLastWriteTime),
        since: ticks(d.ftCreationTime),
        which: 0, // only `Fresh` asks for that
        attributes: d.dwFileAttributes,
        folder,
        go_inside: folder,
        link: false,
    })
}
/// What a new file would replace, with its size and time.
pub fn in_the_way(path: &Path) -> Option<(u64, u64)> {
    own_facts_of(path).ok().map(|facts| (facts.size, facts.modified))
}
/// The size of a file that stands there itself: no folder, and no link to something else.
pub fn size_of_plain(path: &Path) -> Option<u64> {
    let facts = own_facts_of(path).ok().filter(|facts| !facts.folder)?;
    let is_link = facts.attributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && is_link_here(path);
    (!is_link).then_some(facts.size)
}
/// What stands there, link or not.
pub fn occupant(path: &Path) -> Option<Occupant> {
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let (mut d, name) = (BY_HANDLE_FILE_INFORMATION::default(), name_for(path));
    let file = File::open_handle(&name, FILE_READ_ATTRIBUTES, File::ALL, OPEN_EXISTING, flags);
    // mostly there is nothing, and that is known now
    if file.is_none() && matches!(unsafe { GetLastError() }, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND) {
        return None;
    }
    if let Some(h) = file.filter(|h| unsafe { GetFileInformationByHandle(h.as_raw_handle(), &mut d) } != 0) {
        let size = joined(d.nFileSizeHigh, d.nFileSizeLow);
        let which = Some(id_of(h.as_raw_handle(), path));
        return Some(Occupant { which, size, modified: ticks(d.ftLastWriteTime) });
    }
    in_the_way(path).map(|(size, modified)| Occupant { which: None, size, modified })
}
struct Search(HANDLE);
impl Drop for Search {
    fn drop(&mut self) {
        unsafe { FindClose(self.0) };
    }
}
/// Calls f for all that is in a folder, until it returns false; also for what is there but cannot go into an archive, with the reason. An error if the folder cannot
/// be listed, or only in part.
pub fn list_folder(path: &Path, mut f: impl FnMut(OsString, Result<Facts>) -> bool) -> Result {
    let mut d = WIN32_FIND_DATAW::default();
    let mut pattern = name_for(path);
    pattern.pop();
    // Windows takes two of them for one, but not in the names of copies of drives
    if pattern.last() != Some(&u16::from(b'\\')) {
        pattern.push(b'\\'.into());
    }
    pattern.extend("*\0".encode_utf16());
    let (how, flags) = (FindExSearchNameMatch, FIND_FIRST_EX_LARGE_FETCH);
    let search =
        unsafe { FindFirstFileExW(pattern.as_ptr(), FindExInfoBasic, (&raw mut d).cast(), how, null(), flags) };
    if search == INVALID_HANDLE_VALUE {
        let e = last_code();
        return if e == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(error_of(e, path)) };
    }
    let search = Search(search);
    loop {
        let end = d.cFileName.iter().position(|&c| c == 0).unwrap_or(d.cFileName.len());
        let name = OsString::from_wide(&d.cFileName[..end]);
        if name != "." && name != ".." {
            let folder = d.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0;
            let link = d.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 && leads_elsewhere(d.dwReserved0);
            let mut facts = Facts {
                size: if folder { 0 } else { joined(d.nFileSizeHigh, d.nFileSizeLow) },
                modified: ticks(d.ftLastWriteTime),
                since: ticks(d.ftCreationTime),
                which: 0, // only `Fresh` asks for that
                attributes: d.dwFileAttributes,
                folder,
                go_inside: folder && !link,
                link,
            };
            // what the listing says about a folder can be older than the folder
            if facts.go_inside
                && let Ok(own) = facts_of(&path.join(&name))
            {
                facts.modified = own.modified;
            }
            // of a link to a file only what it leads to is of interest; Windows does not go through one that leads to a folder
            let facts = if link && !folder {
                behind(&path.join(&name)).map(|x| Facts { go_inside: false, link: !x.folder, ..x })
            } else {
                Ok(facts)
            };
            if !f(name, facts) {
                return Ok(());
            }
        }
        if unsafe { FindNextFileW(search.0, &mut d) } == 0 {
            break;
        }
    }
    // a listing that breaks off must not pass for a complete one
    match last_code() {
        ERROR_NO_MORE_FILES => Ok(()),
        e => Err(error_of(e, path)),
    }
}

#[cfg(test)]
mod tests {
    use super::leads_elsewhere;

    /// If a file in the cloud passed for a link, nearly everything in such a folder would be missing in archives.
    #[test]
    fn which_files_are_links() {
        // symbolic links, junctions and mounted drives, links of WSL that only Linux can follow
        for tag in [0xa000_000c, 0xa000_0003, 0xa000_001d] {
            assert!(leads_elsewhere(tag), "{tag:x}");
        }
        // OneDrive (two of many), deduplication, compressed by Windows, programs from the store, sockets
        for tag in [0x9000_001a, 0x9000_601a, 0x8000_0013, 0x8000_0017, 0x8000_001b, 0x8000_0023] {
            assert!(!leads_elsewhere(tag), "{tag:x}");
        }
    }
}
