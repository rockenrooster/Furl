//! Files and folders through the Win32 API: positional reads and writes from many threads, long paths, times.
mod mapping;
mod names;
mod scan;

use core::ffi::c_void;
use core::ptr::{from_ref, null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::IO::{DeviceIoControl, GetOverlappedResult, OVERLAPPED, OVERLAPPED_0, OVERLAPPED_0_0};
use windows_sys::Win32::System::Ioctl::{
    DISK_GEOMETRY, FILE_ALLOCATED_RANGE_BUFFER, FSCTL_ALLOW_EXTENDED_DASD_IO, FSCTL_QUERY_ALLOCATED_RANGES,
    GET_LENGTH_INFORMATION, IOCTL_DISK_GET_DRIVE_GEOMETRY, IOCTL_DISK_GET_LENGTH_INFO,
};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcessId, Sleep};

pub use mapping::{Mapping, View, load_soon, never_map, part_size, set_part_size};
pub use names::{lower, lower_wide, native, numbered, wide, wildcard_match};
pub use scan::{Found, now, refresh_size, scan, size_and_time};

use crate::base::Sent;
use crate::base::heap;
use crate::base::pool::{lock, wait};
use crate::{Errc, Error, Result, numbered_archive};

fn classify(e: u32) -> Errc {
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
pub fn error_of(os_code: u32, path: &Path) -> Error {
    Error { code: classify(os_code), path: path.to_path_buf(), os_code, ..Default::default() }
}
/// What went wrong in the last call of a Windows function by this thread.
pub fn last_error(path: &Path) -> Error {
    error_of(unsafe { GetLastError() }, path)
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

/// Something that is read like a file, although nobody has written one.
pub trait MadeUp: Send + Sync {
    fn size(&self) -> u64;
    /// Returns fewer bytes only at the end. Whoever asks twice has to get the same.
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize>;
}
impl core::fmt::Debug for dyn MadeUp {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        write!(f, "{} bytes that are made up", self.size())
    }
}

pub struct File {
    /// None if it is made up.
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
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_shared(path, Self::ALL)
    }
    /// Nobody else can change the file while it is open; fails if somebody could at the moment.
    pub fn open_still(path: &Path) -> Result<Self> {
        Self::open_shared(path, FILE_SHARE_READ | FILE_SHARE_DELETE)
    }
    /// To write to a file that is there. As long as it is open others can only read it, and nobody can open it like this if somebody else
    /// has done so already. With `alone` nobody may even be reading it.
    pub fn open_to_change(path: &Path, alone: bool) -> Result<Self> {
        let (access, share) = (GENERIC_READ | GENERIC_WRITE, if alone { 0 } else { FILE_SHARE_READ });
        let h = Self::open_handle(&native(path), access, share, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL);
        let handle = Ok(h.ok_or_else(|| last_error(path))?);
        Ok(Self { handle, path: path.to_path_buf(), together: OnceLock::new() })
    }
    /// `path`: what messages call it.
    pub fn made_up(made: Arc<dyn MadeUp>, path: &Path) -> Self {
        Self { handle: Err(made), path: path.to_path_buf(), together: OnceLock::new() }
    }
    fn open_shared(path: &Path, share: u32) -> Result<Self> {
        let h = Self::open_handle(&native(path), GENERIC_READ, share, OPEN_EXISTING, FILE_FLAG_SEQUENTIAL_SCAN);
        let handle = Ok(h.ok_or_else(|| last_error(path))?);
        Ok(Self { handle, path: path.to_path_buf(), together: OnceLock::new() })
    }
    /// Fails with `Errc::AlreadyExists` unless `replace`.
    pub fn create(path: &Path, replace: bool) -> Result<Self> {
        let name = native(path);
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
    /// Like `read_at()`, but in steps: `seen` is called for every `step` bytes as soon as they are there and still in the
    /// cache, with their position in `to`. `together`: other threads read the same file at the same time. They would have
    /// to take turns with `read_at()`.
    pub fn read_steps(
        &self, offset: u64, to: &mut [u8], together: bool, step: usize, mut seen: impl FnMut(&[u8], usize),
    ) -> Result<usize> {
        let shared = if together { self.parallel() } else { None };
        let mut done = 0;
        while done < to.len() {
            let n = step.min(to.len() - done);
            let part = &mut to[done..done + n];
            let from = offset + done as u64;
            // the plain way also tells what went wrong
            let got = match shared.and_then(|h| read_overlapped(h, from, part)) {
                Some(got) => got,
                None => self.read_at(from, part)?,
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
    /// The same without anybody watching.
    pub fn read(&self, offset: u64, to: &mut [u8], together: bool) -> Result<usize> {
        self.read_steps(offset, to, together, 1 << 20, |_, _| {})
    }
    fn parallel(&self) -> Option<&OwnedHandle> {
        let open = || {
            self.handle.as_ref().ok()?;
            // By its name, like any other program would. Some drivers get rarer ways wrong.
            let flags = FILE_FLAG_OVERLAPPED | FILE_FLAG_SEQUENTIAL_SCAN;
            let other = Self::open_handle(&native(&self.path), GENERIC_READ, Self::ALL, OPEN_EXISTING, flags)?;
            // somebody may have put another file in its place
            let mine = id_of(self.raw())?;
            (id_of(other.as_raw_handle()) == Some(mine)).then_some(other)
        };
        self.together.get_or_init(open).as_ref()
    }
    pub fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        let mut done = 0;
        while done < from.len() {
            let (rest, mut put) = (&from[done..], 0);
            let mut place = at(offset + done as u64, null_mut());
            let n = rest.len().min(MOST) as u32;
            if unsafe { WriteFile(self.raw(), rest.as_ptr(), n, &mut put, &mut place) } == 0 {
                return Err(last_error(&self.path));
            }
            done += put as usize;
        }
        Ok(())
    }
    /// Does not come back before everything that has been written is on the disk, in whatever caches it was.
    pub fn flush(&self) -> Result {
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
        self.set(FileEndOfFileInfo, &FILE_END_OF_FILE_INFO { EndOfFile: n as i64 })
    }
    /// Marks the file for deletion when it is closed.
    pub fn discard(&self) {
        let _ = self.set(FileDispositionInfo, &FILE_DISPOSITION_INFO { DeleteFile: 1 });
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
                heap::Roomy::add(&mut all, (x.FileOffset as u64, x.Length as u64));
            }
            let Some(last) = some[..n].last().filter(|_| n == some.len()) else { break };
            at = last.FileOffset + last.Length;
        }
        Some(all)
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

/// Which file on which disk.
fn id_of(h: HANDLE) -> Option<(u64, [u8; 16])> {
    let mut id = FILE_ID_INFO::default();
    let size = size_of::<FILE_ID_INFO>() as u32;
    let good = unsafe { GetFileInformationByHandleEx(h, FileIdInfo, (&raw mut id).cast(), size) } != 0;
    good.then_some((id.VolumeSerialNumber, id.FileId.Identifier))
}
/// Whether two paths lead to the same file or folder. False if one of them leads nowhere.
pub fn same_file(a: &Path, b: &Path) -> bool {
    let id = |p: &Path| {
        let flags = FILE_FLAG_BACKUP_SEMANTICS;
        File::open_handle(&native(p), 0, File::ALL, OPEN_EXISTING, flags).and_then(|h| id_of(h.as_raw_handle()))
    };
    id(a).is_some_and(|a| Some(a) == id(b))
}

/// Reads through a handle that was opened for overlapped operations. Nothing if it fails; fewer bytes only at the end of
/// the file.
fn read_overlapped(file: &OwnedHandle, offset: u64, to: &mut [u8]) -> Option<usize> {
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
                if GetLastError() == ERROR_HANDLE_EOF {
                    break;
                }
                return None;
            }
        }
        if got == 0 {
            break;
        }
        done += got as usize;
    }
    Some(done)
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

pub fn set_folder_times(path: &Path, modified: u64) -> Result {
    let h =
        File::open_handle(&native(path), FILE_WRITE_ATTRIBUTES, File::ALL, OPEN_EXISTING, FILE_FLAG_BACKUP_SEMANTICS);
    let h = h.ok_or_else(|| last_error(path))?;
    if unsafe { SetFileTime(h.as_raw_handle(), null(), null(), &filetime(modified)) } == 0 {
        return Err(last_error(path));
    }
    Ok(())
}

/// A file that is written under another name and takes the place of `target` when it is complete. If that does not happen,
/// whatever the reason, nothing of it stays behind.
pub struct NewFile {
    target: PathBuf,
    /// Where it goes instead, because something else is there.
    placed: Option<PathBuf>,
    temporary: PathBuf,
    // The same as the system wants them, made early so that nothing can fail at the end.
    from: Vec<u16>,
    to: Vec<u16>,
    file: Option<Arc<File>>,
    /// The file, under its temporary name.
    there: bool,
}
impl NewFile {
    pub fn new(target: &Path) -> Result<Self> {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let refuse = |why| Error {
            code: Errc::InvalidArgument,
            detail: "Windows does not take this name for a file.".into(),
            path: target.to_path_buf(),
            os_code: why,
        };
        let (process, time) = unsafe { (GetCurrentProcessId(), GetTickCount() % 100_000) };
        let end = format!(".{process}-{time}-{}.tmp", COUNT.fetch_add(1, Ordering::Relaxed) + 1);
        const LONGEST: usize = 255; // name that disks take
        let mut name: Vec<u16> = target.file_name().unwrap_or_default().encode_wide().collect();
        if name.len() > LONGEST {
            return Err(refuse(ERROR_FILENAME_EXCED_RANGE)); // not after all the work
        }
        name.truncate(LONGEST - end.len());
        let mut leaf = OsString::from_wide(&name);
        leaf.push(end);
        let folder = target.parent().unwrap_or(Path::new(""));
        let temporary = folder.join(leaf);
        let (from, to) = (native(&temporary), native(target));
        let file = File::create(&temporary, true).map_err(|e| match e.os_code {
            ERROR_INVALID_NAME => refuse(e.os_code),
            // it is not the new file that is missing
            ERROR_PATH_NOT_FOUND => Error { path: folder.to_path_buf(), ..e },
            _ => Error { path: target.to_path_buf(), ..e },
        })?;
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
    /// Gives the file its name, in one step that nothing can come between. If something with that name is there it is
    /// replaced, or else, if it is to be kept, the file gets a number. Returns the path that it has in the end.
    pub fn put_in_place(mut self, web_mark: &[u8], keep_existing: bool) -> Result<PathBuf> {
        self.close();
        set_web_mark(&self.temporary, web_mark);
        let how = if keep_existing { 0 } else { MOVEFILE_REPLACE_EXISTING };
        let mut number = 2;
        // Virus scanners and backup programs look at files that have just been written, and as long as they do nobody can
        // replace them. That is over in a moment.
        let old = unsafe { GetFileAttributesW(self.to.as_ptr()) };
        let locked = old != INVALID_FILE_ATTRIBUTES && old & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_DIRECTORY) != 0;
        let mut wait = 1;
        while unsafe { MoveFileExW(self.from.as_ptr(), self.to.as_ptr(), how) } == 0 {
            let e = last_error(&self.target);
            if keep_existing && matches!(e.os_code, ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS) {
                let next = numbered_archive(&self.target, number);
                self.to = native(&next);
                self.placed = Some(next);
                number += 1;
                continue;
            }
            let busy = matches!(e.os_code, ERROR_ACCESS_DENIED | ERROR_SHARING_VIOLATION);
            if locked || !busy {
                return Err(e);
            }
            if wait > 1024 {
                // "access denied" is all one learns here, whatever the reason
                let opened = File::open_handle(&self.to, DELETE, File::ALL, OPEN_EXISTING, 0);
                return Err(if opened.is_none() { last_error(&self.target) } else { e });
            }
            unsafe { Sleep(wait) };
            wait *= 2;
        }
        self.there = false;
        Ok(self.placed.take().unwrap_or_else(|| core::mem::take(&mut self.target)))
    }
}
impl Drop for NewFile {
    fn drop(&mut self) {
        self.close();
        if self.there {
            unsafe { DeleteFileW(self.from.as_ptr()) };
        }
    }
}

fn mark_of(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(":Zone.Identifier");
    s.into()
}
/// What marks a file as coming from the internet, to be handed on to files made from it. Empty if it does not.
pub fn web_mark(path: &Path) -> Vec<u8> {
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
        assert_eq!(new.put_in_place(b"[ZoneTransfer]\r\nZoneId=3\r\n", false).unwrap(), path);
        assert!(!temporary.exists());
        assert_eq!(std::fs::read(&path).unwrap(), b"new");
        assert_eq!(web_mark(&path), b"[ZoneTransfer]\r\nZoneId=3\r\n");
        // several that want the same name at the same time: nobody loses anything
        std::fs::create_dir(folder.0.join("b (3).tar.gz")).unwrap();
        let places = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for i in 0..8 {
                let (folder, places) = (&folder.0, &places);
                scope.spawn(move || {
                    let new = NewFile::new(&folder.join("b.tar.gz")).unwrap();
                    new.file().write_at(0, &[i]).unwrap();
                    let place = new.put_in_place(b"", true).unwrap();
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
        let e = NewFile::new(&folder.0.join("a?b")).err().unwrap();
        assert_eq!((e.code, e.os_code), (Errc::InvalidArgument, ERROR_INVALID_NAME));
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
            scan(&inputs, &["*.TMP".into()], &pool, &|_| {
                seen.fetch_add(1, Ordering::Relaxed);
                more
            })
        };
        let (found, skipped) = list(true).unwrap();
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
        assert_eq!((skipped.len(), skipped[0].reason.code), (1, Errc::NotFound));
        assert!(matches!(list(false), Err(crate::base::Fault::Cancelled)));
    }
}
