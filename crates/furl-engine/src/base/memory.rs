//! Hands big blocks of memory from one stage of the work to the next.
//!
//! Fresh memory is expensive: the system has to find, clear and map every page when it is first touched, and to
//! take all of them apart in the end. That can cost more than the work done on them, so blocks are kept and
//! reused.
//!
//! When there is no memory, `take` unwinds with `NoMemory`. The pool and the functions for the outside world turn
//! that into an ordinary error, see `base::pool::attempt`. `heap` has the same for ordinary lists.
use core::cell::Cell;
use core::ffi::c_void;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::{null, null_mut};
use std::alloc::Layout;
use std::sync::{Mutex, MutexGuard, OnceLock};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_PRESERVE_PLACEHOLDER, MEM_RELEASE, MEM_REPLACE_PLACEHOLDER, MEM_RESERVE, MEM_RESERVE_PLACEHOLDER,
    PAGE_NOACCESS, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::{s, w};

use super::{Sent, heap, trace};

/// Smaller requests go to the normal heap.
pub const BIG: usize = 64 << 10;
/// In front of what the caller sees; holds the true size.
const HEAD: usize = 64;
/// The system takes an allocation apart in a single thread, so big blocks consist of several.
const SLICE: usize = 8 << 20;

/// What `take` unwinds with.
pub struct NoMemory;

pub fn no_memory() -> ! {
    std::panic::resume_unwind(Box::new(NoMemory))
}

/// In front of what the caller sees.
#[derive(Clone, Copy)]
#[repr(C)]
struct Head {
    size: usize,  // of the whole block, or 0 if it belongs to an Arena
    slice: usize, // it consists of allocations of this size, one behind the other, if not 0
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Usage {
    pub in_use: usize,
    pub kept: usize,
    /// Of both together.
    pub peak: usize,
}

struct Store {
    free: Vec<(usize, Sent<*mut u8>)>, // by true size; among equals the oldest comes first
    usage: Usage,
}
static STORE: Mutex<Store> = Mutex::new(Store { free: Vec::new(), usage: Usage { in_use: 0, kept: 0, peak: 0 } });
fn store() -> MutexGuard<'static, Store> {
    STORE.lock().unwrap_or_else(|e| e.into_inner())
}

thread_local! {
    static GOODBYE: Cell<bool> = const { Cell::new(false) };
    static ARENA: Cell<*const Arena> = const { Cell::new(null()) };
}

/// Tests let requests fail with this.
#[cfg(feature = "testing")]
pub static REFUSE: OnceLock<fn(usize) -> bool> = OnceLock::new();
#[inline(always)]
fn refused(_bytes: usize) -> bool {
    #[cfg(feature = "testing")]
    if let Some(f) = REFUSE.get() {
        return f(_bytes);
    }
    false
}

/// Calls f for each of the allocations that a block consists of.
unsafe fn each_piece(block: *mut u8, mut f: impl FnMut(*mut u8)) {
    let head = *block.cast::<Head>();
    let step = if head.slice != 0 { head.slice } else { head.size };
    let mut at = 0;
    while at < head.size {
        f(block.add(at));
        at += step;
    }
}

type Allocate = unsafe extern "system" fn(HANDLE, *const c_void, usize, u32, u32, *mut c_void, u32) -> *mut c_void;

/// `bytes` is a multiple of 64 KB. Null if there is no memory.
fn fresh(bytes: usize) -> *mut u8 {
    if refused(bytes) {
        return null_mut();
    }
    // came with Windows 10 1803
    static ALLOCATE: OnceLock<Option<Allocate>> = OnceLock::new();
    let allocate = *ALLOCATE.get_or_init(|| unsafe {
        let library = GetModuleHandleW(w!("kernelbase.dll"));
        GetProcAddress(library, s!("VirtualAlloc2"))
            .map(|f| core::mem::transmute::<unsafe extern "system" fn() -> isize, Allocate>(f))
    });
    const WAY: u32 = MEM_RESERVE | MEM_COMMIT;
    // Pages of 64 KB if the system has them: touched for the first time, they cost half as much as sixteen small
    // ones.
    const PAGES_64K: u32 = 0x2040_0000;
    unsafe {
        let Some(allocate) = allocate else {
            let p: *mut u8 = VirtualAlloc(null(), bytes, WAY, PAGE_READWRITE).cast();
            if !p.is_null() {
                *p.cast() = Head { size: bytes, slice: 0 };
            }
            return p;
        };
        let one = |at: *const u8, size: usize, way: u32| -> *mut u8 {
            let p = allocate(null_mut(), at.cast(), size, way | PAGES_64K, PAGE_READWRITE, null_mut(), 0);
            if !p.is_null() {
                return p.cast();
            }
            allocate(null_mut(), at.cast(), size, way, PAGE_READWRITE, null_mut(), 0).cast()
        };
        if bytes >= 2 * SLICE {
            let place = MEM_RESERVE | MEM_RESERVE_PLACEHOLDER;
            let base: *mut u8 = allocate(null_mut(), null(), bytes, place, PAGE_NOACCESS, null_mut(), 0).cast();
            let mut at = 0;
            while !base.is_null() && at < bytes {
                let last = bytes - at <= SLICE;
                let apart =
                    last || VirtualFree(base.add(at).cast(), SLICE, MEM_RELEASE | MEM_PRESERVE_PLACEHOLDER) != 0;
                if apart && !one(base.add(at), SLICE.min(bytes - at), WAY | MEM_REPLACE_PLACEHOLDER).is_null() {
                    at += SLICE;
                    continue;
                }
                if apart && !last {
                    VirtualFree(base.add(at + SLICE).cast(), 0, MEM_RELEASE);
                }
                VirtualFree(base.add(at).cast(), 0, MEM_RELEASE);
                while at != 0 {
                    at -= SLICE;
                    VirtualFree(base.add(at).cast(), 0, MEM_RELEASE);
                }
                break;
            }
            if !base.is_null() && at >= bytes {
                *base.cast() = Head { size: bytes, slice: SLICE };
                return base;
            }
        }
        let mut p = one(null(), bytes, WAY);
        if p.is_null() {
            p = VirtualAlloc(null(), bytes, WAY, PAGE_READWRITE).cast();
        }
        if !p.is_null() {
            *p.cast() = Head { size: bytes, slice: 0 };
        }
        p
    }
}

fn small(bytes: usize) -> Layout {
    Layout::from_size_align(bytes.max(1), 64).unwrap()
}

/// Memory aligned to 64 bytes. What is in it is whatever was there before. Never null.
#[inline(never)]
pub fn take(bytes: usize) -> *mut u8 {
    if bytes < BIG {
        let ask = || unsafe { std::alloc::alloc(small(bytes)) };
        let p = if refused(bytes) { null_mut() } else { heap::prepared(ask) };
        return if p.is_null() { no_memory() } else { p };
    }
    if bytes > isize::MAX as usize / 2 {
        no_memory();
    }
    let arena = ARENA.get();
    if !arena.is_null() {
        let p = unsafe { (*arena).take(bytes) };
        if !p.is_null() {
            return p;
        }
    }
    // sizes in steps of an eighth, so that similar requests can share blocks
    let step = ((1usize << (bytes + HEAD).ilog2()) / 8).max(64 << 10);
    let mut size = (bytes + HEAD).div_ceil(step) * step;
    let mut p = null_mut();
    {
        let mut s = store();
        // Up to three times as big is fine: its pages are there already, which counts more than leaving some
        // unused.
        let i = s.free.partition_point(|x| x.0 < size);
        if i < s.free.len() && s.free[i].0 <= 3 * size {
            let (true_size, block) = s.free.remove(i);
            size = true_size;
            p = block.get();
            s.usage.kept -= size;
        }
        s.usage.in_use += size;
        s.usage.peak = s.usage.peak.max(s.usage.in_use + s.usage.kept);
    }
    trace::allocated(size, p.is_null());
    if p.is_null() {
        p = fresh(size);
        if p.is_null() {
            make_way();
            p = fresh(size);
        }
        if p.is_null() {
            store().usage.in_use -= size;
            no_memory();
        }
    }
    unsafe { p.add(HEAD) }
}

/// # Safety
/// `p` comes from `take(bytes)` and nobody uses it any more.
pub unsafe fn give(p: *mut u8, bytes: usize) {
    if p.is_null() {
        return;
    }
    if bytes < BIG {
        return std::alloc::dealloc(p, small(bytes));
    }
    let block = p.sub(HEAD);
    let size = (*block.cast::<Head>()).size;
    if size == 0 && Arena::give(block) {
        return;
    }
    {
        let mut s = store();
        s.usage.in_use -= size;
        if !GOODBYE.try_with(Cell::get).unwrap_or(true) {
            let i = s.free.partition_point(|x| x.0 <= size);
            s.free.insert(i, (size, Sent(block)));
            s.usage.kept += size;
            return;
        }
    }
    each_piece(block, |x| release(x));
}

/// Takes what nobody uses out of the store, for `release`: piece by piece, which allows several threads to share
/// the work.
pub fn drain() -> Vec<Sent<*mut u8>> {
    let all = {
        let mut s = store();
        s.usage.kept = 0;
        core::mem::take(&mut s.free)
    };
    let mut out = Vec::with_capacity(all.iter().map(|x| 1 + x.0 / SLICE).sum());
    for (_, block) in all {
        unsafe { each_piece(block.get(), |piece| out.push(Sent(piece))) };
    }
    out
}
/// # Safety
/// `piece` comes from `drain` and is only released once.
pub unsafe fn release(piece: *mut u8) {
    VirtualFree(piece.cast(), 0, MEM_RELEASE);
}
/// Returns what nobody uses to the system.
pub fn trim() {
    for piece in drain() {
        unsafe { release(piece.get()) };
    }
}

/// The same for when there is none left: this needs none itself.
pub fn make_way() {
    // whoever has the lock may be the one that asks for this
    while let Ok(mut s) = STORE.try_lock() {
        let Some((size, block)) = s.free.pop() else { return };
        s.usage.kept -= size;
        drop(s);
        unsafe { each_piece(block.get(), |piece| release(piece)) };
    }
}

/// Of the whole PC: what programs can still have before the system has to put something out to the disk.
pub fn available() -> u64 {
    let mut s = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
    if unsafe { GlobalMemoryStatusEx(&mut s) } != 0 { s.ullAvailPhys } else { 0 }
}
pub fn usage() -> Usage {
    store().usage
}
/// Begins to measure the peak anew.
pub fn reset_peak() {
    let mut s = store();
    s.usage.peak = s.usage.in_use + s.usage.kept;
}

/// While one of these lives, what the calling thread gives back goes to the system at once. For memory that
/// nobody is going to need again: threads that are busy anyway then share the cost, instead of one paying it in
/// the end.
pub struct Goodbye {
    before: bool,
    of_this_thread: PhantomData<*const ()>,
}
pub fn goodbye() -> Goodbye {
    Goodbye { before: GOODBYE.replace(true), of_this_thread: PhantomData }
}
impl Drop for Goodbye {
    fn drop(&mut self) {
        GOODBYE.set(self.before);
    }
}
/// The same for all that the calling thread is still going to give back, because it is about to end.
pub fn leave() {
    GOODBYE.set(true);
}
pub(crate) fn save_tls() -> (*const Arena, bool) {
    (
        ARENA.try_with(Cell::get).unwrap_or(null()),
        GOODBYE.try_with(Cell::get).unwrap_or(false),
    )
}
pub(crate) fn restore_tls(state: (*const Arena, bool)) {
    let _ = ARENA.try_with(|a| a.set(state.0));
    let _ = GOODBYE.try_with(|g| g.set(state.1));
}

/// A stretch of memory that a task uses from its beginning, and the next task again: whatever they do, both touch
/// the same pages, which are there already the second time and perhaps even in the cache.
pub struct Arena {
    base: Cell<*mut u8>,
    used: Cell<usize>,
    there: Cell<usize>,
}
unsafe impl Send for Arena {}

#[repr(C)]
struct ArenaHead {
    none: usize, // where other blocks have their size
    arena: *const Arena,
    begin: usize,
    end: usize,
}
const _: () = assert!(size_of::<ArenaHead>() <= HEAD && size_of::<Head>() <= HEAD);

impl Default for Arena {
    fn default() -> Self {
        Self { base: Cell::new(null_mut()), used: Cell::new(0), there: Cell::new(0) }
    }
}
impl Arena {
    const SIZE: usize = 128 << 20; // of address space

    /// While the result lives, what the calling thread takes comes from the arena, as long as there is room.
    ///
    /// # Safety
    /// All of that is given back before the arena is entered again or goes away, and it stays where it is.
    pub unsafe fn enter(&self) -> Use<'_> {
        self.used.set(0);
        ARENA.set(self);
        Use(PhantomData)
    }

    /// Null when there is no room.
    fn take(&self, bytes: usize) -> *mut u8 {
        unsafe {
            if self.base.get().is_null() && !refused(bytes) {
                self.base.set(VirtualAlloc(null(), Self::SIZE, MEM_RESERVE, PAGE_NOACCESS).cast());
            }
            let (base, used) = (self.base.get(), self.used.get());
            if base.is_null() || used >= Self::SIZE - HEAD || bytes > Self::SIZE - used - HEAD {
                return null_mut();
            }
            let end = (used + HEAD + bytes + 63) & !63;
            let there = self.there.get();
            if end > there {
                let more = end.next_multiple_of(4 << 20).min(Self::SIZE);
                if refused(bytes)
                    || VirtualAlloc(base.add(there).cast(), more - there, MEM_COMMIT, PAGE_READWRITE).is_null()
                {
                    return null_mut();
                }
                self.there.set(more);
            }
            let block = base.add(used);
            *block.cast() = ArenaHead { none: 0, arena: self, begin: used, end };
            self.used.set(end);
            block.add(HEAD)
        }
    }
    /// False if the block is not from an arena.
    unsafe fn give(block: *mut u8) -> bool {
        let head = &*block.cast::<ArenaHead>();
        if head.none != 0 {
            return false;
        }
        let arena = &*head.arena;
        if arena.used.get() == head.end {
            arena.used.set(head.begin);
        }
        true
    }
}
impl Drop for Arena {
    fn drop(&mut self) {
        if !self.base.get().is_null() {
            unsafe { VirtualFree(self.base.get().cast(), 0, MEM_RELEASE) };
        }
    }
}
pub struct Use<'a>(PhantomData<(&'a Arena, *const ())>);
impl Drop for Use<'_> {
    fn drop(&mut self) {
        ARENA.set(null());
    }
}
/// Suspends the use of an arena by the calling thread, for results that others are going to need.
pub struct Outside {
    before: *const Arena,
}
pub fn outside() -> Outside {
    Outside { before: ARENA.replace(null()) }
}
impl Drop for Outside {
    fn drop(&mut self) {
        ARENA.set(self.before);
    }
}

/// Working memory for tasks: as many objects as tasks run at the same time, rather than one per thread, and no
/// more than there are tasks left to use them.
pub struct Stock<T> {
    inner: Mutex<(Vec<Box<T>>, usize)>,
}
impl<T> Default for Stock<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T> Stock<T> {
    pub const fn new() -> Self {
        Self { inner: Mutex::new((Vec::new(), 0)) }
    }
    fn lock(&self) -> MutexGuard<'_, (Vec<Box<T>>, usize)> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Announces that take() will be called `tasks` more times.
    pub fn expect(&self, tasks: usize) {
        self.lock().1 += tasks;
    }
    /// Corrects that: no more than so often from now on.
    pub fn expect_at_most(&self, tasks: usize) {
        let mut s = self.lock();
        s.1 = s.1.min(tasks);
    }
}
impl<T: Default> Stock<T> {
    pub fn take(&self) -> Lease<'_, T> {
        let there = {
            let mut s = self.lock();
            s.1 = s.1.saturating_sub(1);
            s.0.pop() // the last one returned is the one most likely in the cache
        };
        Lease { from: self, what: Some(there.unwrap_or_else(heap::boxed)) }
    }
}
pub struct Lease<'a, T> {
    from: &'a Stock<T>,
    what: Option<Box<T>>,
}
impl<T> Deref for Lease<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.what.as_ref().unwrap()
    }
}
impl<T> DerefMut for Lease<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.what.as_mut().unwrap()
    }
}
impl<T> Drop for Lease<'_, T> {
    fn drop(&mut self) {
        let x = self.what.take().unwrap();
        {
            let mut s = self.from.lock();
            if s.0.len() < s.1 {
                s.0.push(x);
                return;
            }
        }
        let _last = goodbye();
        drop(x);
    }
}
