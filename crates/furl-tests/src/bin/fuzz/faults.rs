//! A system that fails. The calls of this program into the system go through a table that the loader fills in. Here they
//! are led through functions that fail on demand, as with a bad disk, a lost connection or too little memory, and single
//! pages of mapped files cannot be read or written.
use std::ffi::{CStr, c_void};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use furl_engine::base::{heap, memory};
use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_CRC, ERROR_DISK_FULL, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_READY, ERROR_SHARING_VIOLATION,
    EXCEPTION_ACCESS_VIOLATION, EXCEPTION_IN_PAGE_ERROR, HANDLE, HMODULE, INVALID_HANDLE_VALUE, SetLastError,
};
use windows_sys::Win32::Storage::FileSystem::{FileEndOfFileInfo, WIN32_FIND_DATAW};
use windows_sys::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, IMAGE_NT_HEADERS64,
};
use windows_sys::Win32::System::IO::OVERLAPPED;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    FILE_MAP_READ, FILE_MAP_WRITE, MEMORY_BASIC_INFORMATION, PAGE_NOACCESS, PAGE_READWRITE, VirtualProtect,
    VirtualQuery,
};
use windows_sys::Win32::System::SystemServices::{IMAGE_DOS_HEADER, IMAGE_IMPORT_DESCRIPTOR};
use windows_sys::core::BOOL;

/// Calls into the system since `begin()`, and the one that fails.
static COUNT: AtomicI64 = AtomicI64::new(0);
static FAILS_AT: AtomicI64 = AtomicI64::new(-1);
static FAILED: Mutex<&str> = Mutex::new("");
/// Pages of the mappings since then, one behind the other, and the bad one.
static PAGES: AtomicI64 = AtomicI64::new(0);
static BAD_PAGE: AtomicI64 = AtomicI64::new(-1);
static PAGE_ERRORS: AtomicU32 = AtomicU32::new(0);
static BAD_PLACE: AtomicPtr<u8> = AtomicPtr::new(null_mut());
/// Which mappings: `FILE_MAP_READ` or `FILE_MAP_WRITE`.
static ACCESS: AtomicU32 = AtomicU32::new(FILE_MAP_READ);
const PAGE: usize = 4096;

pub enum Fault {
    None,
    Call(i64),
    Page(i64),
}
pub fn begin(access: u32, fault: Fault) {
    let (call, page) = match fault {
        Fault::None => (-1, -1),
        Fault::Call(n) => (n, -1),
        Fault::Page(n) => (-1, n),
    };
    *FAILED.lock().unwrap() = "";
    ACCESS.store(access, Relaxed);
    COUNT.store(0, Relaxed);
    PAGES.store(0, Relaxed);
    PAGE_ERRORS.store(0, Relaxed);
    BAD_PLACE.store(null_mut(), Relaxed);
    FAILS_AT.store(call, Relaxed);
    BAD_PAGE.store(page, Relaxed);
}
pub struct Seen {
    pub calls: i64,
    pub pages: i64,
    pub page_errors: u32,
    pub failed: &'static str,
}
pub fn end() -> Seen {
    FAILS_AT.store(-1, Relaxed);
    BAD_PAGE.store(-1, Relaxed);
    Seen {
        calls: COUNT.load(Relaxed),
        pages: PAGES.load(Relaxed),
        page_errors: PAGE_ERRORS.load(Relaxed),
        failed: *FAILED.lock().unwrap(),
    }
}
fn hit(name: &'static str) -> bool {
    if COUNT.fetch_add(1, Relaxed) != FAILS_AT.load(Relaxed) {
        return false;
    }
    *FAILED.lock().unwrap() = name;
    true
}

/// What has been done to a file, in this order. Before a flush the system does it in any order, or not at all if the power fails.
#[derive(Clone)]
pub enum Op {
    Write(u64, Vec<u8>),
    Size(u64),
    Flush,
}
/// Writes since `lie()`, and the one that puts something else on the disk, which nobody is told.
static WRITES: AtomicI64 = AtomicI64::new(0);
static LIES_AT: AtomicI64 = AtomicI64::new(-1);
pub fn lie(which: Option<i64>) {
    WRITES.store(0, Relaxed);
    LIES_AT.store(which.unwrap_or(-1), Relaxed);
}
pub fn writes() -> i64 {
    LIES_AT.store(-1, Relaxed);
    WRITES.load(Relaxed)
}
/// What this call is to write instead, if it is its turn.
unsafe fn lied(name: &str, a: &[usize]) -> Option<Vec<u8>> {
    if name != "WriteFile" || WRITES.fetch_add(1, Relaxed) != LIES_AT.load(Relaxed) || a[2] == 0 {
        return None;
    }
    let mut bytes = std::slice::from_raw_parts(a[1] as *const u8, a[2]).to_vec();
    let at = a[2] * 5 / 7; // anywhere is as good as anywhere else
    bytes[at] ^= 1 << (at % 8);
    Some(bytes)
}
/// The argument with number k, unless it is where the bytes of that lie.
unsafe fn instead<T: Copy>(k: usize, x: T, other: &Option<Vec<u8>>) -> T {
    match other {
        Some(bytes) if k == 1 => {
            assert!(size_of::<T>() == size_of::<*const u8>());
            std::mem::transmute_copy(&bytes.as_ptr())
        }
        _ => x,
    }
}
static RECORDS: AtomicBool = AtomicBool::new(false);
static JOURNAL: Mutex<Vec<Op>> = Mutex::new(Vec::new());
/// From here on everything is written down that is written to files, whichever these are.
pub fn record() {
    JOURNAL.lock().unwrap().clear();
    RECORDS.store(true, Relaxed);
}
pub fn recorded() -> Vec<Op> {
    RECORDS.store(false, Relaxed);
    std::mem::take(&mut JOURNAL.lock().unwrap())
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
    JOURNAL.lock().unwrap().push(op);
}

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
unsafe fn original<F: Copy>(name: &str) -> F {
    let mut there = null();
    each_place(name, |place| there = *place);
    assert!(!there.is_null(), "{name} is not in the table of imports");
    std::mem::transmute_copy(&there)
}
unsafe fn redirect(name: &str, to: *const c_void) {
    each_place(name, |place| {
        let mut old = 0;
        VirtualProtect(place.cast(), size_of::<usize>(), PAGE_READWRITE, &mut old);
        *place = to;
    });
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
                if RECORDS.load(Relaxed) {
                    write_down(stringify!($name), &[$($a as usize),*]);
                }
                let other = lied(stringify!($name), &[$($a as usize),*]);
                let mut k = 0;
                $(let $a = instead(k, $a, &other); k += 1;)*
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
    if view.is_null() || access != ACCESS.load(Relaxed) {
        return view;
    }
    let mut m: MEMORY_BASIC_INFORMATION = std::mem::zeroed();
    VirtualQuery(view, &mut m, size_of::<MEMORY_BASIC_INFORMATION>());
    let n = (m.RegionSize / PAGE) as i64;
    let (bad, before) = (BAD_PAGE.load(Relaxed), PAGES.fetch_add(n, Relaxed));
    if bad >= before && bad < before + n {
        let place = view.byte_add((bad - before) as usize * PAGE);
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
        PAGE_ERRORS.fetch_add(1, Relaxed);
    }
    EXCEPTION_CONTINUE_SEARCH
}

// ---- memory

/// Requests for memory since the count began, and the one that is refused, perhaps with all that follow.
pub struct Requests {
    count: AtomicI64,
    refused: AtomicI64,
    forever: AtomicBool,
}
impl Requests {
    const fn new() -> Self {
        Self { count: AtomicI64::new(0), refused: AtomicI64::new(-1), forever: AtomicBool::new(false) }
    }
    pub fn begin(&self, refused: Option<i64>, forever: bool) {
        self.refused.store(-1, Relaxed);
        self.count.store(0, Relaxed);
        self.forever.store(forever, Relaxed);
        self.refused.store(refused.unwrap_or(-1), Relaxed);
    }
    pub fn count(&self) -> i64 {
        self.count.load(Relaxed)
    }
    fn next(&self) -> bool {
        let (n, at) = (self.count.fetch_add(1, Relaxed), self.refused.load(Relaxed));
        n == at || (at >= 0 && n > at && self.forever.load(Relaxed))
    }
}
/// For blocks, and lists that can become large: whoever asks has to deal with a refusal.
pub static LARGE: Requests = Requests::new();
/// For all the little things.
pub static LITTLE: Requests = Requests::new();
fn refuse(_bytes: usize) -> bool {
    LARGE.next()
}
fn refuse_in_heap(_bytes: usize, prepared: bool) -> bool {
    if prepared { LARGE.next() } else { LITTLE.next() }
}

/// Before the engine asks for functions by name.
pub fn install() {
    _ = memory::REFUSE.set(refuse);
    _ = heap::testing::REFUSE.set(refuse_in_heap);
    unsafe {
        lead_all();
        _ = MAP.set(original("MapViewOfFile"));
        redirect("MapViewOfFile", map as *const c_void);
        _ = FIND.set(original("GetProcAddress"));
        redirect("GetProcAddress", find as *const c_void);
        AddVectoredExceptionHandler(1, Some(as_page_error));
    }
}
