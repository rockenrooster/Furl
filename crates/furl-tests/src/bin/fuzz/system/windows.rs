//! The calls of a program into Windows go through a table that the loader fills in. Here they are led through functions of ours.
use std::ffi::{CStr, c_void};
use std::fs::{self, File};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt, symlink_file};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, Ordering::Relaxed};

use furl_engine::base::heap;
use furl_tests::system::{original, redirect};
use windows_sys::Wdk::System::Threading::NtQueryInformationThread;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_CRC, ERROR_DISK_FULL, ERROR_IO_PENDING, ERROR_NOT_ENOUGH_MEMORY,
    ERROR_NOT_READY, ERROR_SHARING_VIOLATION, EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR, GetLastError,
    HANDLE, HMODULE, INVALID_HANDLE_VALUE, LocalFree, SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_READ, FileEndOfFileInfo, GetDiskFreeSpaceExW, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    LockFileEx, WIN32_FIND_DATAW,
};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SEM_FAILCRITICALERRORS,
    SEM_NOGPFAULTERRORBOX, SetErrorMode, SetUnhandledExceptionFilter,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_PROCESS_MEMORY, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
    GetModuleHandleExW, GetModuleHandleW,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW as map_file, FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION,
    MEMORY_MAPPED_VIEW_ADDRESS, MapViewOfFile, PAGE_NOACCESS, PAGE_READWRITE, UnmapViewOfFile, VirtualProtect,
    VirtualQuery,
};
use windows_sys::Win32::System::ProcessStatus::{
    GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
};
use windows_sys::Win32::System::Threading::{
    BELOW_NORMAL_PRIORITY_CLASS, GetCurrentProcess, GetCurrentProcessId, GetPriorityClass, GetProcessAffinityMask,
    GetProcessHandleCount, GetThreadDescription, IDLE_PRIORITY_CLASS, OpenThread, SetPriorityClass,
    SetProcessAffinityMask, THREAD_QUERY_INFORMATION,
};
use windows_sys::core::BOOL;

use crate::faults::{
    Op, as_many, bad_page_in, hit, instead, is_full, is_recording, lied, note_op, note_page_error, part_of,
};
use crate::watch::die;

/// Which mappings a bad page can be in.
pub const READ: u32 = FILE_MAP_READ;
pub const WRITE: u32 = FILE_MAP_WRITE;
const PAGE: usize = 4096;
static BAD_PLACE: AtomicPtr<u8> = AtomicPtr::new(null_mut());

/// The bytes that go to the disk instead of those that somebody wants to write there, if it is time for that.
unsafe fn lie_about(name: &str, a: &[usize]) -> Option<Vec<u8>> {
    if name == "WriteFile" { lied(std::slice::from_raw_parts(a[1] as *const u8, a[2])) } else { None }
}
fn needs_room(name: &str, a: &[usize]) -> bool {
    name == "WriteFile" || name == "SetFileInformationByHandle" && a[1] == FileEndOfFileInfo as usize
}
fn only_a_part(name: &str, a: &[usize]) -> Option<usize> {
    matches!(name, "ReadFile" | "WriteFile").then(|| part_of(a[2], name == "WriteFile"))
}
unsafe fn write_down(name: &str, a: &[usize]) {
    let op = match name {
        "WriteFile" if a[4] != 0 => {
            let place = (*(a[4] as *const OVERLAPPED)).Anonymous.Anonymous;
            let bytes = std::slice::from_raw_parts(a[1] as *const u8, a[2]);
            // however much that is, it is not the engine that asks for this memory
            let copy = heap::prepared(|| bytes.to_vec());
            Op::Write(u64::from(place.OffsetHigh) << 32 | u64::from(place.Offset), copy)
        }
        "SetFileInformationByHandle" if a[1] == FileEndOfFileInfo as usize => Op::Size(*(a[2] as *const u64)),
        "FlushFileBuffers" => Op::Flush,
        _ => return,
    };
    note_op(op);
}

/// Functions that fail with a result and an error code when it is their turn.
macro_rules! lead {
    ($($name:ident($($a:ident: $t:ty),*) -> $r:ty, $result:expr, $error:expr;)*) => {
        $(#[allow(non_snake_case)]
        mod $name {
            use super::*;
            type Function = unsafe extern "system" fn($($t),*) -> $r;
            static ORIGINAL: OnceLock<Function> = OnceLock::new();
            unsafe extern "system" fn ours($($a: $t),*) -> $r {
                if hit(stringify!($name)) {
                    SetLastError($error);
                    return $result;
                }
                if needs_room(stringify!($name), &[$($a as usize),*]) && is_full() {
                    SetLastError(ERROR_DISK_FULL);
                    return $result;
                }
                if is_recording() {
                    write_down(stringify!($name), &[$($a as usize),*]);
                }
                let other = lie_about(stringify!($name), &[$($a as usize),*]);
                let n = only_a_part(stringify!($name), &[$($a as usize),*]);
                let mut k = 0;
                $(let $a = as_many(k, instead(k, $a, &other), n); k += 1;)*
                _ = k;
                ORIGINAL.get().unwrap()($($a),*)
            }
            pub unsafe fn install() {
                _ = ORIGINAL.set(original(stringify!($name)));
                redirect(stringify!($name), ours as *const c_void);
            }
        })*
        unsafe fn lead_all() {
            $($name::install();)*
        }
    };
}
type Any = *const c_void;
lead! {
    ReadFile(f: HANDLE, to: *mut u8, n: u32, done: *mut u32, o: *mut OVERLAPPED) -> BOOL, 0, ERROR_CRC;
    WriteFile(f: HANDLE, from: *const u8, n: u32, done: *mut u32, o: *mut OVERLAPPED) -> BOOL, 0, ERROR_CRC;
    CreateFileW(name: *const u16, access: u32, share: u32, security: Any, how: u32, flags: u32, like: HANDLE) -> HANDLE,
        INVALID_HANDLE_VALUE, ERROR_SHARING_VIOLATION;
    CreateFileMappingW(f: HANDLE, security: Any, protect: u32, high: u32, low: u32, name: *const u16) -> HANDLE,
        null_mut(), ERROR_NOT_ENOUGH_MEMORY;
    FlushFileBuffers(f: HANDLE) -> BOOL, 0, ERROR_CRC;
    GetFileSizeEx(f: HANDLE, size: *mut i64) -> BOOL, 0, ERROR_NOT_READY;
    SetFileInformationByHandle(f: HANDLE, class: i32, what: Any, size: u32) -> BOOL, 0, ERROR_DISK_FULL;
    MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> BOOL, 0, ERROR_ACCESS_DENIED;
    CreateDirectoryW(name: *const u16, security: Any) -> BOOL, 0, ERROR_ACCESS_DENIED;
    GetOverlappedResult(f: HANDLE, o: *const OVERLAPPED, done: *mut u32, wait: BOOL) -> BOOL, 0, ERROR_CRC;
    CreateThread(security: Any, stack: usize, start: Any, x: Any, flags: u32, id: *mut u32) -> HANDLE,
        null_mut(), ERROR_NOT_ENOUGH_MEMORY;
    BCryptGenRandom(a: Any, to: *mut u8, n: u32, flags: u32) -> i32, -1, ERROR_NOT_ENOUGH_MEMORY;
    FindNextFileW(f: HANDLE, found: *mut WIN32_FIND_DATAW) -> BOOL, 0, ERROR_CRC;
}

// ---- mappings

type Map = unsafe extern "system" fn(HANDLE, u32, u32, u32, usize) -> *mut c_void;
static MAP: OnceLock<Map> = OnceLock::new();
unsafe extern "system" fn map(f: HANDLE, access: u32, high: u32, low: u32, size: usize) -> *mut c_void {
    if hit("MapViewOfFile") {
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    spoil(MAP.get().unwrap()(f, access, high, low, size), access)
}
// Some functions are only there on newer systems, so the program asks for them by name: the one that maps files that
// are being made in several parts, and the one that finds a place for those.
type Find = unsafe extern "system" fn(HMODULE, *const u8) -> *const c_void;
static FIND: OnceLock<Find> = OnceLock::new();
type Map3 = unsafe extern "system" fn(HANDLE, HANDLE, Any, u64, usize, u32, u32, Any, u32) -> *mut c_void;
static MAP3: OnceLock<Map3> = OnceLock::new();
type Allocate = unsafe extern "system" fn(HANDLE, Any, usize, u32, u32, Any, u32) -> *mut c_void;
static ALLOCATE: OnceLock<Allocate> = OnceLock::new();
unsafe extern "system" fn find(library: HMODULE, name: *const u8) -> *const c_void {
    let there = FIND.get().unwrap()(library, name);
    if there.is_null() || (name as usize) < 65536 {
        return there;
    }
    match CStr::from_ptr(name.cast()).to_bytes() {
        b"MapViewOfFile3" => {
            MAP3.get_or_init(|| std::mem::transmute::<*const c_void, Map3>(there));
            map3 as *const c_void
        }
        b"VirtualAlloc2" => {
            ALLOCATE.get_or_init(|| std::mem::transmute::<*const c_void, Allocate>(there));
            allocate as *const c_void
        }
        _ => there,
    }
}
unsafe extern "system" fn map3(
    f: HANDLE, process: HANDLE, base: Any, at: u64, size: usize, kind: u32, protect: u32, more: Any, count: u32,
) -> *mut c_void {
    if hit("MapViewOfFile3") {
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    spoil(MAP3.get().unwrap()(f, process, base, at, size, kind, protect, more, count), FILE_MAP_WRITE)
}
unsafe extern "system" fn allocate(
    process: HANDLE, base: Any, size: usize, kind: u32, protect: u32, more: Any, count: u32,
) -> *mut c_void {
    if hit("VirtualAlloc2") {
        SetLastError(ERROR_NOT_ENOUGH_MEMORY);
        return null_mut();
    }
    ALLOCATE.get().unwrap()(process, base, size, kind, protect, more, count)
}
/// Makes a page of a view unusable if it is the one that should be.
unsafe fn spoil(view: *mut c_void, access: u32) -> *mut c_void {
    if view.is_null() {
        return view;
    }
    let mut m: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    VirtualQuery(view, &mut m, size_of::<MEMORY_BASIC_INFORMATION>());
    if let Some(bad) = bad_page_in(m.RegionSize / PAGE, access) {
        let place = view.byte_add(bad * PAGE);
        let mut old = 0;
        if VirtualProtect(place, PAGE, PAGE_NOACCESS, &mut old) != 0 {
            BAD_PLACE.store(place.cast(), Relaxed);
        }
    }
    view
}
/// What the system says when a page of a mapped file cannot be read or written.
unsafe extern "system" fn as_page_error(e: *mut EXCEPTION_POINTERS) -> i32 {
    let r = &mut *(*e).ExceptionRecord;
    let (bad, at) = (BAD_PLACE.load(Relaxed) as usize, r.ExceptionInformation[1]);
    if r.ExceptionCode == EXCEPTION_ACCESS_VIOLATION && bad != 0 && (bad..bad + PAGE).contains(&at) {
        r.ExceptionCode = EXCEPTION_IN_PAGE_ERROR;
        r.NumberParameters = 3;
        r.ExceptionInformation[2] = 0xc000_009c; // STATUS_DEVICE_DATA_ERROR
        note_page_error();
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// Before the engine asks for functions by name.
pub fn install() {
    unsafe {
        lead_all();
        _ = MAP.set(original("MapViewOfFile"));
        redirect("MapViewOfFile", map as *const c_void);
        _ = FIND.set(original("GetProcAddress"));
        redirect("GetProcAddress", find as *const c_void);
        AddVectoredExceptionHandler(1, Some(as_page_error));
    }
}

// ---- this process

unsafe extern "system" fn on_crash(e: *const EXCEPTION_POINTERS) -> i32 {
    let r = &*(*e).ExceptionRecord;
    let at = (r.ExceptionAddress as usize).wrapping_sub(GetModuleHandleW(null()) as usize);
    die(format!("CRASHED: exception {:08x} at +{at:x}", r.ExceptionCode), 2);
}
/// Reports what would end the process otherwise.
pub fn watch_for_crashes() {
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        SetUnhandledExceptionFilter(Some(on_crash));
    }
}
/// A file as memory, which survives the process however it ends. Null if that does not work.
pub fn lasting_memory(path: &Path, size: usize) -> *mut u8 {
    let mut how = File::options();
    let Ok(f) = how.read(true).write(true).create(true).truncate(true).share_mode(FILE_SHARE_READ).open(path) else {
        return null_mut();
    };
    unsafe {
        let m = map_file(f.as_raw_handle(), null(), PAGE_READWRITE, 0, size as u32, null());
        if m.is_null() {
            return null_mut();
        }
        let view = MapViewOfFile(m, FILE_MAP_WRITE, 0, 0, size).Value;
        CloseHandle(m);
        view.cast()
    }
}
/// So that the file can be deleted.
pub fn let_go(memory: *mut u8, _size: usize) {
    unsafe { UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS { Value: memory.cast() }) };
}
/// Bytes that this process has at the moment, and the most it has ever had.
pub fn usage() -> (usize, usize) {
    unsafe {
        let mut m: PROCESS_MEMORY_COUNTERS_EX = std::mem::zeroed();
        let size = size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
        GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut m).cast::<PROCESS_MEMORY_COUNTERS>(), size);
        (m.PrivateUsage, m.PeakPagefileUsage)
    }
}
/// How many things of the system this process has open, and its threads: what they are called, or else in which module they have begun.
/// Without those of Windows, which begin in ntdll.dll: it starts some to load libraries, for example, and they stay for a while.
pub fn handles_and_threads() -> (usize, Vec<String>) {
    unsafe {
        let (me, mut handles) = (GetCurrentProcess(), 0);
        GetProcessHandleCount(me, &mut handles);
        let (id, all) = (GetCurrentProcessId(), CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0));
        let mut t = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let (mut threads, mut more) = (Vec::new(), Thread32First(all, &mut t));
        while more != 0 {
            if t.th32OwnerProcessID == id {
                threads.push(told_of(t.th32ThreadID));
            }
            more = Thread32Next(all, &mut t);
        }
        CloseHandle(all);
        threads.retain(|x| !x.eq_ignore_ascii_case("ntdll.dll"));
        (handles as usize, threads)
    }
}
unsafe fn told_of(thread: u32) -> String {
    let h = OpenThread(THREAD_QUERY_INFORMATION, 0, thread);
    if h.is_null() {
        return "one that has just ended".into();
    }
    let (mut name, mut begin, mut module, mut file) = (null_mut(), null_mut::<c_void>(), null_mut(), [0u16; 300]);
    GetThreadDescription(h, &mut name);
    // where it has begun, which has no name in the headers
    NtQueryInformationThread(h, 9, (&raw mut begin).cast(), size_of_val(&begin) as u32, null_mut());
    CloseHandle(h);
    let length = if name.is_null() { 0 } else { (0..).take_while(|&i| *name.add(i) != 0).count() };
    let own = (0..length).map(|i| *name.add(i)).collect::<Vec<u16>>();
    LocalFree(name.cast());
    if !own.is_empty() {
        return String::from_utf16_lossy(&own);
    }
    let how = GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    GetModuleHandleExW(how, begin.cast(), &mut module);
    let n = GetModuleFileNameW(module, file.as_mut_ptr(), file.len() as u32) as usize;
    let file = PathBuf::from(String::from_utf16_lossy(&file[..n]));
    file.file_name().map_or_else(String::new, |x| x.to_string_lossy().into_owned())
}
/// There is no such limit here.
pub struct FewFiles;
impl FewFiles {
    pub fn at_most(_files: u64) -> Option<Self> {
        None
    }
}
/// Whatever goes wrong here must not drag the computer down, so the system limits the memory of this process.
pub fn limit_memory(bytes: usize) {
    unsafe {
        let mut limit: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limit.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_PROCESS_MEMORY;
        limit.ProcessMemoryLimit = bytes;
        let job = CreateJobObjectW(null(), null());
        let size = size_of_val(&limit) as u32;
        SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limit).cast(), size);
        AssignProcessToJobObject(job, GetCurrentProcess());
    }
}
/// Others work on this computer as well. `processors`: 0 for all of them, or how many to stay on.
pub fn behave(processors: u32) {
    unsafe {
        let me = GetCurrentProcess();
        if GetPriorityClass(me) != IDLE_PRIORITY_CLASS {
            SetPriorityClass(me, BELOW_NORMAL_PRIORITY_CLASS);
        }
        let (mut ours, mut all, mut chosen) = (0usize, 0usize, 0usize);
        if processors == 0 || GetProcessAffinityMask(me, &mut ours, &mut all) == 0 {
            return;
        }
        for _ in 0..processors {
            chosen |= ours & ours.wrapping_neg();
            ours &= ours.wrapping_sub(1);
        }
        if chosen != 0 {
            SetProcessAffinityMask(me, chosen);
        }
    }
}

// ---- files

/// Something that keeps others from a file, or from a part of it.
pub type Lock = File;
/// So that nobody else can open the file.
pub fn lock(path: &Path) -> Lock {
    File::options().read(true).share_mode(0).open(path).unwrap()
}
/// So that nobody else can read some bytes of it. None where there is no such thing.
pub fn lock_part(path: &Path, at: usize) -> Option<Lock> {
    let f = File::options().read(true).share_mode(FILE_SHARE_READ).open(path).unwrap();
    unsafe {
        let mut place: OVERLAPPED = std::mem::zeroed();
        place.Anonymous.Anonymous.Offset = at as u32;
        let how = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
        let r = LockFileEx(f.as_raw_handle(), how, 0, 100, 0, &mut place);
        assert!(r != 0 || GetLastError() == ERROR_IO_PENDING, "a part of a file cannot be locked");
    }
    Some(f)
}
/// False if that is not possible here.
pub fn link_to_file(there: &Path, link: &Path) -> bool {
    let there = there.to_string_lossy();
    symlink_file(there.strip_prefix(r"\\?\").unwrap_or(&there), link).is_ok()
}
/// How much room there is for files in a folder.
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    let folder: Vec<u16> = folder.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    let known = unsafe { GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, null_mut(), null_mut()) } != 0;
    known.then_some(free)
}

/// Paths of any length, taken literally.
pub fn literal(p: &Path) -> PathBuf {
    let s = p.to_string_lossy();
    if s.starts_with(r"\\?\") {
        return p.to_path_buf();
    }
    let whole = std::path::absolute(p).unwrap();
    PathBuf::from(format!(r"\\?\{}", whole.to_string_lossy()))
}
/// Deletes what is below a folder of ours. Links are taken away, not followed. Folders can lie very deep, so nothing here
/// calls itself.
pub fn clear(folder: &Path) {
    const FOLDER: u32 = 16;
    let (mut folders, mut next) = (vec![folder.to_path_buf()], 0);
    while next < folders.len() {
        for e in fs::read_dir(&folders[next]).into_iter().flatten().flatten() {
            let (path, Ok(m)) = (e.path(), e.metadata()) else { continue };
            if m.permissions().readonly() {
                let mut p = m.permissions();
                #[allow(clippy::permissions_set_readonly_false)] // there are no others on Windows
                p.set_readonly(false);
                _ = fs::set_permissions(&path, p);
            }
            if m.file_attributes() & FOLDER == 0 {
                _ = fs::remove_file(&path);
            } else if m.is_symlink() {
                _ = fs::remove_dir(&path);
            } else {
                folders.push(path);
            }
        }
        next += 1;
    }
    for f in folders[1..].iter().rev() {
        _ = fs::remove_dir(f);
    }
}
