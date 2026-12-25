//! For tests: every block of memory ends right before a page that nobody may touch, and its place is never used again. Whoever reads or writes
//! past the end of a block, or uses one that has been given back, is stopped right there, instead of spoiling something that breaks much
//! later. That takes several times as long.
use core::ptr::{copy_nonoverlapping, null_mut, write_bytes};
use core::slice::from_raw_parts;
use core::sync::atomic::{AtomicUsize, Ordering};
use std::alloc::{GlobalAlloc, Layout, System};

use super::system;

const PAGE: usize = 4096;
/// Address space for all blocks there are ever going to be. When it is used up, they come from the usual place again.
const SPACE: usize = 1 << 40;
/// Where that begins, or 0 while this is switched off.
static BASE: AtomicUsize = AtomicUsize::new(0);
static USED: AtomicUsize = AtomicUsize::new(0);

/// For everything that the program asks for from now on.
pub fn switch_on() {
    if !is_on() {
        BASE.store(system::reserve(SPACE) as usize, Ordering::Release);
    }
}
pub fn is_on() -> bool {
    BASE.load(Ordering::Acquire) != 0
}
/// Whether a block comes from here.
pub fn has(p: *const u8) -> bool {
    is_on() && (p as usize).wrapping_sub(BASE.load(Ordering::Relaxed)) < SPACE
}

/// What a block takes with its alignment, and in whole pages.
const fn sizes(l: Layout) -> (usize, usize) {
    let size = if l.size() == 0 { 1 } else { l.size() }.next_multiple_of(l.align());
    (size, size.next_multiple_of(PAGE))
}
/// What stands in fresh blocks, and has to stand around them in the end: another number every time, so that nobody can rely on it.
fn filling(begin: *const u8) -> u8 {
    (begin as usize / PAGE % 251) as u8 + 1
}
/// Null if this is switched off, or there is no memory.
pub fn get(l: Layout) -> *mut u8 {
    let (size, room) = sizes(l);
    if !is_on() || l.align() > PAGE || room > SPACE / 16 {
        return null_mut();
    }
    let at = USED.fetch_add(room + PAGE, Ordering::Relaxed);
    if at + room + PAGE > SPACE {
        USED.store(SPACE, Ordering::Relaxed);
        return null_mut();
    }
    let begin = (BASE.load(Ordering::Relaxed) + at) as *mut u8;
    unsafe {
        if !system::commit(begin, room) {
            return null_mut();
        }
        write_bytes(begin, filling(begin), room);
        begin.add(room - size)
    }
}
/// # Safety
/// `p` comes from `get(l)`, and nobody uses it any more.
pub unsafe fn give(p: *mut u8, l: Layout) {
    let (size, room) = sizes(l);
    let begin = p.sub(room - size);
    let (before, behind) = (from_raw_parts(begin, room - size), from_raw_parts(p.add(l.size()), size - l.size()));
    if before.iter().chain(behind).any(|x| *x != filling(begin)) {
        eprintln!("somebody has written around a block of {} bytes", l.size());
        std::process::abort();
    }
    system::withdraw(begin, room);
}

/// Stands between the program and its heap.
pub struct Guarded;
unsafe impl GlobalAlloc for Guarded {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let p = get(l);
        if p.is_null() { System.alloc(l) } else { p }
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        let p = get(l);
        if p.is_null() {
            return System.alloc_zeroed(l);
        }
        write_bytes(p, 0, l.size());
        p
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        if !is_on() {
            return System.realloc(p, l, size);
        }
        let new = self.alloc(Layout::from_size_align_unchecked(size, l.align()));
        if !new.is_null() {
            copy_nonoverlapping(p, new, size.min(l.size()));
            self.dealloc(p, l);
        }
        new
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        if has(p) { give(p, l) } else { System.dealloc(p, l) }
    }
}
