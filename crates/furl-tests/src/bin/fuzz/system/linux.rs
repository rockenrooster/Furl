//! The calls of a program into the libraries of Linux go through a table that the loader fills in. Here they are led through functions of ours.
use std::ffi::{c_char, c_int, c_void};
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicPtr, AtomicUsize, Ordering::Relaxed};

use libc::{
    DIR, EACCES, EAGAIN, EINTR, EIO, ENOMEM, ENOSPC, MAP_FAILED, MAP_FIXED, MAP_SHARED, PROT_READ, PROT_WRITE,
    SA_ONSTACK, SA_SIGINFO, SIGABRT, SIGBUS, SIGFPE, SIGILL, SIGSEGV, dirent64, mmap, munmap, off_t, off64_t,
    pthread_attr_t, pthread_t, sigaction, siginfo_t, size_t, ssize_t, stat64,
};

use furl_engine::base::heap;
use furl_tests::system::{original, redirect};

use crate::faults::{
    Op, as_many, bad_page_in, hit, instead, is_full, is_interrupted, is_recording, lied, note_op, note_page_error,
    part_of,
};
use crate::watch::say;

/// Which mappings a bad page can be in.
pub const READ: u32 = 0;
pub const WRITE: u32 = 1;
const PAGE: usize = 4096;
static BAD_PLACE: AtomicPtr<u8> = AtomicPtr::new(null_mut());

fn set_error(e: c_int) {
    unsafe { *libc::__errno_location() = e };
}

/// Functions that fail with a result and an error code when it is their turn. Not every program has all of them.
macro_rules! lead {
    ($($name:ident($($a:ident: $t:ty),*) -> $r:ty, $result:expr, $error:expr;)*) => {
        $(#[allow(non_snake_case)]
        mod $name {
            use super::*;
            type Function = unsafe extern "C" fn($($t),*) -> $r;
            static ORIGINAL: OnceLock<Function> = OnceLock::new();
            unsafe extern "C" fn ours($($a: $t),*) -> $r {
                if hit(stringify!($name)) {
                    set_error($error);
                    return $result;
                }
                if can_be_interrupted(stringify!($name)) && is_interrupted() {
                    set_error(EINTR);
                    return $result;
                }
                if matches!(stringify!($name), "pwrite64" | "ftruncate64" | "fallocate") && is_full() {
                    set_error(ENOSPC);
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
                if let Some(f) = original(stringify!($name)) {
                    _ = ORIGINAL.set(f);
                    redirect(stringify!($name), ours as *const c_void);
                }
            }
        })*
        unsafe fn lead_all() {
            $($name::install();)*
        }
    };
}
type Start = extern "C" fn(*mut c_void) -> *mut c_void;
lead! {
    pread64(f: c_int, to: *mut c_void, n: size_t, at: off64_t) -> ssize_t, -1, EIO;
    pwrite64(f: c_int, from: *const c_void, n: size_t, at: off64_t) -> ssize_t, -1, EIO;
    open(name: *const c_char, how: c_int, mode: c_int) -> c_int, -1, EACCES;
    fdatasync(f: c_int) -> c_int, -1, EIO;
    fstat64(f: c_int, to: *mut stat64) -> c_int, -1, EIO;
    fallocate(f: c_int, how: c_int, at: off_t, size: off_t) -> c_int, -1, EIO;
    ftruncate64(f: c_int, size: off64_t) -> c_int, -1, ENOSPC;
    rename(from: *const c_char, to: *const c_char) -> c_int, -1, EACCES;
    mkdir(name: *const c_char, mode: libc::mode_t) -> c_int, -1, EACCES;
    readdir64(folder: *mut DIR) -> *mut dirent64, null_mut(), EIO;
    pthread_create(id: *mut pthread_t, how: *const pthread_attr_t, f: Start, x: *mut c_void) -> c_int, EAGAIN, EAGAIN;
}
/// The bytes that go to the disk instead of those that somebody wants to write there, if it is time for that.
unsafe fn lie_about(name: &str, a: &[usize]) -> Option<Vec<u8>> {
    if name == "pwrite64" { lied(std::slice::from_raw_parts(a[1] as *const u8, a[2])) } else { None }
}
fn can_be_interrupted(name: &str) -> bool {
    matches!(name, "pread64" | "pwrite64" | "open" | "fdatasync" | "fallocate" | "ftruncate64")
}
fn only_a_part(name: &str, a: &[usize]) -> Option<usize> {
    matches!(name, "pread64" | "pwrite64").then(|| part_of(a[2], name == "pwrite64"))
}
unsafe fn write_down(name: &str, a: &[usize]) {
    note_op(match name {
        "pwrite64" => {
            let bytes = std::slice::from_raw_parts(a[1] as *const u8, a[2]);
            // however much that is, it is not the engine that asks for this memory
            Op::Write(a[3] as u64, heap::prepared(|| bytes.to_vec()))
        }
        "ftruncate64" => Op::Size(a[1] as u64),
        "fdatasync" => Op::Flush,
        _ => return,
    });
}

// ---- mappings

type Map = unsafe extern "C" fn(*mut c_void, size_t, c_int, c_int, c_int, off_t) -> *mut c_void;
static MAP: OnceLock<Map> = OnceLock::new();
unsafe extern "C" fn map(
    at: *mut c_void, size: size_t, access: c_int, how: c_int, f: c_int, from: off_t,
) -> *mut c_void {
    let of_file = how & MAP_SHARED != 0;
    if of_file && hit("mmap") {
        set_error(ENOMEM);
        return MAP_FAILED;
    }
    let view = MAP.get().unwrap()(at, size, access, how, f, from);
    if of_file && view != MAP_FAILED {
        spoil(view, size, access);
    }
    view
}
/// Makes a page of a view unusable if it is the one that should be: a file without anything in it stands for it then.
unsafe fn spoil(view: *mut c_void, size: usize, access: c_int) {
    let kind = if access & PROT_WRITE != 0 { WRITE } else { READ };
    let Some(bad) = bad_page_in(size.div_ceil(PAGE), kind) else { return };
    static NOTHING: OnceLock<c_int> = OnceLock::new();
    let nothing = *NOTHING.get_or_init(|| libc::syscall(libc::SYS_memfd_create, c"nothing".as_ptr(), 0) as c_int);
    let place = view.byte_add(bad * PAGE);
    if MAP.get().unwrap()(place, PAGE, access, MAP_SHARED | MAP_FIXED, nothing, 0) == place {
        BAD_PLACE.store(place.cast(), Relaxed);
    }
}
/// Who deals with that: the engine.
static ENGINE: OnceLock<sigaction> = OnceLock::new();
unsafe extern "C" fn on_page_error(signal: c_int, info: *mut siginfo_t, context: *mut c_void) {
    let (bad, at) = (BAD_PLACE.load(Relaxed) as usize, (*info).si_addr() as usize);
    if bad != 0 && (bad..bad + PAGE).contains(&at) {
        note_page_error();
    }
    let f: unsafe extern "C" fn(c_int, *mut siginfo_t, *mut c_void) =
        std::mem::transmute(ENGINE.get().unwrap().sa_sigaction);
    f(signal, info, context);
}
unsafe fn handle(signal: c_int, f: unsafe extern "C" fn(c_int, *mut siginfo_t, *mut c_void)) -> sigaction {
    let (mut ours, mut before): (sigaction, sigaction) = (std::mem::zeroed(), std::mem::zeroed());
    ours.sa_sigaction = f as *const () as usize;
    ours.sa_flags = SA_SIGINFO | SA_ONSTACK;
    sigaction(signal, &ours, &mut before);
    before
}

pub fn install() {
    _ = furl_engine::base::disk::with_disk(|| ()); // now the engine takes care of the signal
    // AddressSanitizer has a `mmap` of its own, which is in no table (`tools/sanitize.py`). There, disks do not fail.
    if cfg!(furl_sanitized) {
        return;
    }
    unsafe {
        _ = ENGINE.set(handle(SIGBUS, on_page_error));
        lead_all();
        _ = MAP.set(original("mmap").expect("mmap is not in the table"));
        redirect("mmap", map as *const c_void);
    }
}

// ---- this process

unsafe extern "C" fn on_crash(signal: c_int, info: *mut siginfo_t, _: *mut c_void) {
    say(format!("CRASHED: signal {signal} because of {:p}", (*info).si_addr()));
    // This runs on a stack for signals. `exit` gives that of the first thread back, which would be another crash, and nobody would know this one by its number.
    libc::_exit(2);
}
/// Reports what would end the process otherwise.
pub fn watch_for_crashes() {
    for signal in [SIGSEGV, SIGILL, SIGFPE, SIGABRT] {
        unsafe { handle(signal, on_crash) };
    }
}
/// A file as memory, which survives the process however it ends. Null if that does not work.
pub fn lasting_memory(path: &Path, size: usize) -> *mut u8 {
    use std::os::fd::AsRawFd;
    let made = File::options().read(true).write(true).create(true).truncate(true).open(path);
    let Ok(f) = made.and_then(|f| f.set_len(size as u64).map(|()| f)) else { return null_mut() };
    let p = unsafe { mmap(null_mut(), size, PROT_READ | PROT_WRITE, MAP_SHARED, f.as_raw_fd(), 0) };
    if p == MAP_FAILED { null_mut() } else { p.cast() }
}
pub fn let_go(memory: *mut u8, size: usize) {
    unsafe { munmap(memory.cast(), size) };
}
/// Bytes that this process has at the moment, and the most it has ever had, as far as somebody has looked.
pub fn usage() -> (usize, usize) {
    static MOST: AtomicUsize = AtomicUsize::new(0);
    let told = fs::read_to_string("/proc/self/status").unwrap_or_default();
    let of = |name: &str| {
        let line = told.lines().find_map(|line| line.strip_prefix(name))?;
        Some(line.split_whitespace().next()?.parse::<usize>().ok()? << 10)
    };
    let now = of("RssAnon:").unwrap_or(0);
    (now, MOST.fetch_max(now, Relaxed).max(now))
}
/// How many files this process has open, and what its threads are called.
pub fn handles_and_threads() -> (usize, Vec<String>) {
    let files = fs::read_dir("/proc/self/fd").map_or(0, |all| all.count());
    let threads = fs::read_dir("/proc/self/task").into_iter().flatten().flatten();
    let name = |t: fs::DirEntry| fs::read_to_string(t.path().join("comm")).unwrap_or_default().trim().to_string();
    (files - 1, threads.map(name).collect())
}
/// For as long as it lives, this process cannot have more open files.
pub struct FewFiles(libc::rlimit);
impl FewFiles {
    pub fn at_most(files: u64) -> Option<Self> {
        let mut before = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut before) != 0 {
                return None;
            }
            let few = libc::rlimit { rlim_cur: files, ..before };
            (libc::setrlimit(libc::RLIMIT_NOFILE, &few) == 0).then_some(Self(before))
        }
    }
}
impl Drop for FewFiles {
    fn drop(&mut self) {
        unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &self.0) };
    }
}
/// Whatever goes wrong here must not drag the computer down, so the system limits the memory of this process.
pub fn limit_memory(bytes: usize) {
    // AddressSanitizer reserves terabytes when it begins, and here they would count
    if cfg!(furl_sanitized) {
        return;
    }
    let limit = libc::rlimit { rlim_cur: bytes as u64, rlim_max: bytes as u64 };
    unsafe { libc::setrlimit(libc::RLIMIT_DATA, &limit) };
}
/// Others work on this computer as well. `processors`: 0 for all of them, or how many to stay on.
pub fn behave(processors: u32) {
    unsafe {
        libc::nice(5);
        let mut all = [0u64; 16];
        let size = size_of_val(&all);
        if processors == 0 || libc::sched_getaffinity(0, size, all.as_mut_ptr().cast()) != 0 {
            return;
        }
        let mut left = processors;
        for word in &mut all {
            let mut chosen = 0;
            while left != 0 && *word != 0 {
                chosen |= *word & word.wrapping_neg();
                *word &= *word - 1;
                left -= 1;
            }
            *word = chosen;
        }
        libc::sched_setaffinity(0, size, all.as_ptr().cast());
    }
}

// ---- files

/// Something that keeps others from a file.
pub type Lock = File;
/// So that nobody else can open the file.
pub fn lock(path: &Path) -> Lock {
    furl_tests::system::keep_away_from(path).expect("files on this disk cannot be kept from others")
}
/// So that nobody else can read some bytes of it. None where there is no such thing.
pub fn lock_part(_path: &Path, _at: usize) -> Option<Lock> {
    None
}
/// False if that is not possible here.
pub fn link_to_file(there: &Path, link: &Path) -> bool {
    symlink(there, link).is_ok()
}
/// How much room there is for files in a folder.
pub fn free_space(folder: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let name = std::ffi::CString::new(folder.as_os_str().as_bytes()).ok()?;
    let mut s: libc::statvfs64 = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs64(name.as_ptr(), &mut s) } == 0).then(|| s.f_bavail * s.f_frsize)
}

/// Paths of any length, taken literally.
pub fn literal(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap()
}
/// Deletes what is below a folder of ours. Links are taken away, not followed. Folders can lie very deep, so nothing here
/// calls itself.
pub fn clear(folder: &Path) {
    let (mut folders, mut next) = (vec![folder.to_path_buf()], 0);
    while next < folders.len() {
        for e in fs::read_dir(&folders[next]).into_iter().flatten().flatten() {
            let (path, Ok(m)) = (e.path(), e.metadata()) else { continue };
            if m.is_dir() {
                furl_tests::system::unlock(&path, &m);
                folders.push(path);
            } else {
                _ = fs::remove_file(&path);
            }
        }
        next += 1;
    }
    for f in folders[1..].iter().rev() {
        _ = fs::remove_dir(f);
    }
}
