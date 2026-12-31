use std::ffi::{CStr, OsString, c_void};
use std::fs::{self, File, Metadata};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::ptr::null;
use std::sync::OnceLock;
use std::time::Duration;

use windows_sys::Win32::Foundation::{ERROR_NETNAME_DELETED, FILETIME, HANDLE, SetLastError};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK,
    FILE_WRITE_ATTRIBUTES, FileBasicInfo, GetFileType, GetFinalPathNameByHandleW, LOCKFILE_FAIL_IMMEDIATELY,
    LockFileEx, SetFileAttributesW, SetFileInformationByHandle, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Diagnostics::Debug::IMAGE_NT_HEADERS64;
use windows_sys::Win32::System::IO::{DeviceIoControl, OVERLAPPED};
use windows_sys::Win32::System::Ioctl::{FSCTL_SET_REPARSE_POINT, FSCTL_SET_SPARSE};
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{PAGE_READWRITE, VirtualProtect};
use windows_sys::Win32::System::SystemServices::{IMAGE_DOS_HEADER, IMAGE_IMPORT_DESCRIPTOR};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetPriorityClass, GetProcessTimes, IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS,
    SetThreadAffinityMask,
};
use windows_sys::core::{BOOL, s, w};

/// Whether programs can keep others from writing to a file.
pub const LOCKS_FILES: bool = true;

/// Whether the system's library for archives can only pack and unpack GZIP. That of Windows 11 learned the rest with an update in its third year.
pub fn has_old_library() -> bool {
    let mut version = [0u32; 71];
    version[0] = size_of_val(&version) as u32;
    unsafe {
        let tell = GetProcAddress(GetModuleHandleW(w!("ntdll.dll")), s!("RtlGetVersion")).unwrap();
        core::mem::transmute::<_, unsafe extern "system" fn(*mut u32) -> i32>(tell)(version.as_mut_ptr());
    }
    version[3] < 22000 // the build
}
/// Read-only and hidden.
pub fn attributes_of(m: &Metadata) -> u32 {
    m.file_attributes() & (FILE_ATTRIBUTE_READONLY | FILE_ATTRIBUTE_HIDDEN)
}
/// FILETIME
pub fn modified(m: &Metadata) -> u64 {
    m.last_write_time()
}
pub fn set_attributes(path: &Path, read_only: bool, hidden: bool) {
    let name: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let read_only = if read_only { FILE_ATTRIBUTE_READONLY } else { 0 };
    let attributes = read_only | if hidden { FILE_ATTRIBUTE_HIDDEN } else { 0 };
    assert_ne!(unsafe { SetFileAttributesW(name.as_ptr(), attributes) }, 0);
}
/// As long as the result lives nobody can read the file. None if that cannot be had.
pub fn keep_away_from(path: &Path) -> Option<File> {
    Some(File::options().read(true).share_mode(0).open(path).unwrap())
}
/// As long as the result lives nobody can write to the first bytes of the file, but to all others. None if that cannot be had.
pub fn keep_the_beginning(path: &Path, bytes: u32) -> Option<File> {
    let file = File::options().read(true).open(path).unwrap();
    let mut place = OVERLAPPED::default();
    let done = unsafe { LockFileEx(file.as_raw_handle(), LOCKFILE_FAIL_IMMEDIATELY, 0, bytes, 0, &mut place) };
    assert_ne!(done, 0);
    Some(file)
}
/// To write to a file, as programs do that let others read and write at the same time. With `delete` they may even delete it.
pub fn open_to_write(path: &Path, append: bool, delete: bool) -> std::io::Result<File> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | if delete { FILE_SHARE_DELETE } else { 0 };
    let mut how = File::options();
    if append { how.append(true) } else { how.write(true) }.share_mode(share).open(path)
}
pub fn write_at(file: &File, at: u64, bytes: &[u8]) {
    assert_eq!(file.seek_write(bytes, at).unwrap(), bytes.len());
}
/// Names that are no Unicode, with the first and the last letter that are given: half of a character is missing. And what they are called in
/// archives.
pub fn odd_names() -> [(OsString, String); 2] {
    [0xd83d, 0xd83e].map(|half| (OsString::from_wide(&[b'x'.into(), half, b'y'.into()]), "x\u{fffd}y".into()))
}
/// Files that only another system can have. False if this one has nothing of that kind.
pub fn add_peculiar_files(_folder: &Path, _again: bool) -> bool {
    false
}
/// What is left out of it takes no space.
pub fn make_sparse(file: &File) {
    let (none, mut done) = (core::ptr::null_mut(), 0);
    unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, none, 0, none, 0, &mut done, none.cast()) };
}
/// Keeps the calling thread on one processor.
pub fn stay_on(processor: usize) {
    unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << processor) };
}
/// So that others can delete it again.
pub fn unlock(path: &Path, m: &Metadata) {
    if m.permissions().readonly() {
        let mut p = m.permissions();
        #[allow(clippy::permissions_set_readonly_false)] // there are no others on Windows
        p.set_readonly(false);
        _ = fs::set_permissions(path, p);
    }
}

/// Whoever has extracted a file can always read it here. See Linux.
pub struct Opened;
impl Opened {
    pub fn new(_path: &Path) -> Self {
        Self
    }
    pub fn whole(_folder: &Path) -> Self {
        Self
    }
}
/// On Linux it matters when that is.
impl Drop for Opened {
    fn drop(&mut self) {}
}

/// How long the processors have worked for this program.
pub fn busy_time() -> Duration {
    let [mut created, mut ended, mut kernel, mut user] = [FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 }; 4];
    assert!(unsafe { GetProcessTimes(GetCurrentProcess(), &mut created, &mut ended, &mut kernel, &mut user) } != 0);
    let ticks = |t: FILETIME| (u64::from(t.dwHighDateTime) << 32) + u64::from(t.dwLowDateTime);
    Duration::from_nanos(100 * (ticks(kernel) + ticks(user)))
}

/// Makes a link, to a folder if that is one. False if this user may not.
pub fn link_to(there: &Path, link: &Path) -> bool {
    use std::os::windows::fs::{symlink_dir, symlink_file};
    if there.is_dir() { symlink_dir(there, link).is_ok() } else { symlink_file(there, link).is_ok() }
}

/// Makes a file look as if nothing about it had changed since then, whatever its date says.
pub fn unchanged_since(path: &Path, time: u64) -> bool {
    let file = File::options().access_mode(FILE_WRITE_ATTRIBUTES).open(path).unwrap();
    let (about, size) =
        (FILE_BASIC_INFO { ChangeTime: time as i64, ..Default::default() }, size_of::<FILE_BASIC_INFO>());
    unsafe {
        SetFileInformationByHandle(file.as_raw_handle(), FileBasicInfo, (&raw const about).cast(), size as u32) != 0
    }
}
/// Marks the link itself, not what it leads to, as Windows does with those for old programs.
pub fn hide_link(link: &Path) {
    let name: Vec<u16> = link.as_os_str().encode_wide().chain([0]).collect();
    assert_ne!(unsafe { SetFileAttributesW(name.as_ptr(), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM) }, 0);
}
/// A junction, for which nobody needs a right.
pub fn junction_to(there: &Path, link: &Path) -> bool {
    fs::create_dir(link).unwrap();
    let to: Vec<u16> = r"\??\".encode_utf16().chain(there.as_os_str().encode_wide()).collect();
    // The kind, how much comes, and nothing; where two names begin, and how long they are. The second one is only for people, and empty.
    let size = 2 * to.len() as u16;
    let mut data = vec![0x0003, 0xa000, size + 12, 0, 0, size, size + 2, 0];
    data.extend(to.into_iter().chain([0, 0]));
    let flags = FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT;
    let folder = File::options().write(true).custom_flags(flags).open(link).unwrap();
    let (from, bytes, none, mut done) = (data.as_ptr().cast(), 2 * data.len() as u32, core::ptr::null_mut(), 0);
    let (to, what) = (folder.as_raw_handle(), FSCTL_SET_REPARSE_POINT);
    unsafe { DeviceIoControl(to, what, from, bytes, none, 0, &mut done, none.cast()) != 0 }
}

/// Programs begin with the priority of whoever starts them if that is a low one.
pub fn at_usual_priority(program: &mut std::process::Command) {
    std::os::windows::process::CommandExt::creation_flags(program, NORMAL_PRIORITY_CLASS);
}
/// Whether a program that is running takes the processor only while nobody else wants it.
pub fn lets_others_go_first(program: &std::process::Child) -> bool {
    unsafe { GetPriorityClass(program.as_raw_handle()) == IDLE_PRIORITY_CLASS }
}

// ---- the table through which the calls of a program into Windows go, which the loader fills in

/// Calls f(place) for every place in the table that holds this function.
unsafe fn each_place(name: &str, mut f: impl FnMut(*mut *const c_void)) {
    let base = GetModuleHandleW(null()).cast::<u8>().cast_const();
    let headers = base.add((*base.cast::<IMAGE_DOS_HEADER>()).e_lfanew as usize).cast::<IMAGE_NT_HEADERS64>();
    let table = (*headers).OptionalHeader.DataDirectory[1].VirtualAddress;
    let mut library = base.add(table as usize).cast::<IMAGE_IMPORT_DESCRIPTOR>();
    while (*library).Name != 0 {
        let mut names = base.add((*library).Anonymous.OriginalFirstThunk as usize).cast::<usize>();
        let mut places = base.add((*library).FirstThunk as usize).cast::<*const c_void>().cast_mut();
        while *names != 0 {
            // the first two bytes are a hint for the loader; some functions have only a number
            if *names >> 63 == 0 && CStr::from_ptr(base.add(*names + 2).cast()).to_bytes() == name.as_bytes() {
                f(places);
            }
            names = names.add(1);
            places = places.add(1);
        }
        library = library.add(1);
    }
}
/// What it holds for this function.
///
/// # Safety
/// `F` is the type of that function.
pub unsafe fn original<F: Copy>(name: &str) -> F {
    let mut there = null();
    each_place(name, |place| there = *place);
    assert!(!there.is_null(), "{name} is not in the table of imports");
    std::mem::transmute_copy(&there)
}
/// Leads all calls of this function that the program makes to another one.
///
/// # Safety
/// That has to take and return the same.
pub unsafe fn redirect(name: &str, to: *const c_void) {
    each_place(name, |place| {
        let mut old = 0;
        VirtualProtect(place.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old);
        *place = to;
    });
}

type Next = unsafe extern "system" fn(HANDLE, *mut WIN32_FIND_DATAW) -> BOOL;
static NEXT: OnceLock<Next> = OnceLock::new();
unsafe extern "system" fn next(search: HANDLE, found: *mut WIN32_FIND_DATAW) -> BOOL {
    let there = NEXT.get().unwrap()(search, found);
    if there != 0 {
        let name = &(*found).cFileName;
        let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
        if super::breaks_off_at(&OsString::from_wide(&name[..end])) {
            SetLastError(ERROR_NETNAME_DELETED);
            return 0;
        }
    }
    there
}
pub(super) fn watch_listings() {
    NEXT.get_or_init(|| unsafe {
        let there = original("FindNextFileW");
        redirect("FindNextFileW", next as *const c_void);
        there
    });
}

/// The files and folders below this one that this program itself has open.
pub fn open_below(folder: &Path) -> Vec<OsString> {
    type Ask = unsafe extern "system" fn(HANDLE, u32, *mut c_void, u32, *mut u32) -> i32;
    const HANDLES: u32 = 51; // ProcessHandleInformation: how many, nothing, and five words for each
    let ask = unsafe { GetProcAddress(GetModuleHandleW(w!("ntdll.dll")), s!("NtQueryInformationProcess")) };
    let ask: Ask = unsafe { std::mem::transmute(ask.unwrap()) };
    let (mut all, mut size) = (vec![0usize; 1 << 16], 0);
    let room = 8 * all.len() as u32;
    assert_eq!(unsafe { ask(GetCurrentProcess(), HANDLES, all.as_mut_ptr().cast(), room, &mut size) }, 0);
    let folder = fs::canonicalize(folder).unwrap();
    let path_of = |handle: HANDLE| {
        let mut path = vec![0u16; 4096];
        // others, such as pipes, may never answer
        let is_file = unsafe { GetFileType(handle) } == FILE_TYPE_DISK;
        let n = is_file.then(|| unsafe { GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), 4096, 0) })?;
        Some(OsString::from_wide(path.get(..n as usize)?))
    };
    let handles = all[2..].chunks(5).take(all[0]).map(|x| x[0] as HANDLE);
    handles.filter_map(path_of).filter(|x| Path::new(x).starts_with(&folder)).collect()
}
