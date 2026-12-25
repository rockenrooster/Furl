//! Memory from Linux.
use core::ffi::c_void;
use core::ptr::null_mut;

use libc::{
    MADV_HUGEPAGE, MAP_ANONYMOUS, MAP_FAILED, MAP_NORESERVE, MAP_PRIVATE, PROT_NONE, PROT_READ, PROT_WRITE, madvise,
    mmap, mprotect, munmap,
};

use super::told_by;

/// Pages of 2 MB, which cost less for each byte than those of 4 KB when they are touched for the first time.
const HUGE: usize = 2 << 20;

fn map(bytes: usize, access: i32, more: i32) -> *mut u8 {
    let p = unsafe { mmap(null_mut(), bytes, access, MAP_PRIVATE | MAP_ANONYMOUS | more, -1, 0) };
    if p == MAP_FAILED { null_mut() } else { p.cast() }
}
/// A block of so many bytes, a multiple of 64 KB, with zeros in it. Large ones can be given back in parts of `slice` bytes, which several
/// threads can share: then the second number is `slice`, else 0. Null if there is no memory.
pub fn big_block(bytes: usize, slice: usize) -> (*mut u8, usize) {
    let p = map(bytes, PROT_READ | PROT_WRITE, 0);
    if !p.is_null() && bytes >= 2 * HUGE {
        // the system may have other plans
        unsafe { madvise(p.cast(), bytes, MADV_HUGEPAGE) };
    }
    (p, if bytes >= 2 * slice { slice } else { 0 })
}
/// Address space alone. `commit()` puts memory there. Null if there is none.
pub fn reserve(bytes: usize) -> *mut u8 {
    map(bytes, PROT_NONE, MAP_NORESERVE)
}
/// False if there is no memory.
///
/// # Safety
/// The stretch lies in what `reserve()` has given, and begins and ends with a page.
pub unsafe fn commit(at: *mut u8, bytes: usize) -> bool {
    mprotect(at.cast::<c_void>(), bytes, PROT_READ | PROT_WRITE) == 0
}
/// Takes the memory away again and leaves the address space reserved.
///
/// # Safety
/// `commit()` has put it there, and nobody uses it any more.
#[cfg(feature = "testing")]
pub unsafe fn withdraw(at: *mut u8, bytes: usize) {
    let way = MAP_PRIVATE | MAP_ANONYMOUS | MAP_NORESERVE | libc::MAP_FIXED;
    mmap(at.cast::<c_void>(), bytes, PROT_NONE, way, -1, 0);
}
/// # Safety
/// It lies in a block or in what `reserve()` has given, and nobody uses it any more.
pub unsafe fn give_back(at: *mut u8, bytes: usize) {
    munmap(at.cast::<c_void>(), bytes);
}

/// A line like "MemAvailable:   12345 kB", in bytes.
fn number_after(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().find_map(|line| line.strip_prefix(name))?;
    let number = line.split_whitespace().next()?.parse::<u64>().ok()?;
    Some(if line.ends_with("kB") { number * 1024 } else { number })
}
/// What the group of processes that this one is in may still have, as in a container.
fn left_in_group() -> u64 {
    let groups = told_by("/proc/self/cgroup").unwrap_or_default();
    let mut group = groups.lines().find_map(|line| line.strip_prefix("0::")).unwrap_or("/").trim_end_matches('/');
    let mut left = u64::MAX;
    loop {
        let of = |file: &str| told_by(&format!("/sys/fs/cgroup{group}/{file}"));
        let number = |file: &str| of(file).and_then(|x| x.trim().parse::<u64>().ok());
        if let (Some(most), Some(now)) = (number("memory.max"), number("memory.current")) {
            // files that are only kept in case somebody wants them again make way
            let files = of("memory.stat").and_then(|x| number_after(&x, "file ")).unwrap_or(0);
            left = left.min(most.saturating_sub(now.saturating_sub(files)));
        }
        let Some(end) = group.rfind('/') else { return left };
        group = &group[..end];
    }
}
/// Of the whole PC: what programs can still have before the system has to put something out to the disk.
pub fn available() -> u64 {
    let all = told_by("/proc/meminfo").unwrap_or_default();
    number_after(&all, "MemAvailable:").unwrap_or(0).min(left_in_group())
}
/// What programs can still ask for before the system refuses, on the disk as well.
pub fn left_to_ask_for() -> u64 {
    let all = told_by("/proc/meminfo").unwrap_or_default();
    let of = |name| number_after(&all, name).unwrap_or(0);
    // usually it gives away more than it has, and ends somebody when all want it at once
    let left = if told_by("/proc/sys/vm/overcommit_memory").is_some_and(|x| x.trim() == "2") {
        of("CommitLimit:").saturating_sub(of("Committed_AS:"))
    } else {
        of("MemAvailable:") + of("SwapFree:")
    };
    left.min(left_in_group())
}
