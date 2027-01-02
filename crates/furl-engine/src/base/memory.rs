//! Hands big blocks of memory from one stage of the work to the next.
//!
//! Fresh memory is expensive: the system has to find, clear and map every page when it is first touched, and to
//! take all of them apart in the end. That can cost more than the work done on them, so blocks are kept and
//! reused.
//!
//! When there is no memory, `take` unwinds with `NoMemory`. The pool and the functions for the outside world turn
//! that into an ordinary error, see `base::pool::attempt`. `heap` has the same for ordinary lists.
use core::cell::Cell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::ptr::{null, null_mut};
use std::alloc::Layout;
#[cfg(feature = "testing")]
use std::sync::OnceLock;
use std::sync::{Mutex, MutexGuard};

#[cfg(feature = "testing")]
use super::guard;
pub use super::system::{available, installed, left_to_ask_for};
use super::{Sent, heap, system, trace};

/// Smaller requests go to the normal heap.
pub const BIG: usize = if cfg!(furl_sanitized) { usize::MAX } else { 64 << 10 }; // `tools/sanitize.py`: only the ordinary heap is watched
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

/// A block that nobody uses.
struct Free {
    size: usize,
    block: Sent<*mut u8>,
    /// When it came back, in blocks that had come back before.
    since: u64,
}
struct Store {
    free: Vec<Free>, // by true size; among equals the oldest comes first
    usage: Usage,
    returned: u64,
}
static STORE: Mutex<Store> =
    Mutex::new(Store { free: Vec::new(), usage: Usage { in_use: 0, kept: 0, peak: 0 }, returned: 0 });
impl Store {
    /// The one that has been waiting longest.
    fn oldest(&mut self) -> Option<Free> {
        let i = (0..self.free.len()).min_by_key(|&i| self.free[i].since)?;
        let x = self.free.remove(i);
        self.usage.kept -= x.size;
        Some(x)
    }
}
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

/// One of the allocations that blocks consist of.
pub struct Piece(*mut u8, usize);
unsafe impl Send for Piece {}
unsafe impl Sync for Piece {}

/// Calls f for each of them.
unsafe fn each_piece(block: *mut u8, mut f: impl FnMut(Piece)) {
    let head = *block.cast::<Head>();
    let step = if head.slice != 0 { head.slice } else { head.size };
    for at in (0..head.size).step_by(step) {
        f(Piece(block.add(at), step.min(head.size - at)));
    }
}

/// `bytes` is a multiple of 64 KB. Null if there is no memory.
fn fresh(bytes: usize) -> *mut u8 {
    if refused(bytes) {
        return null_mut();
    }
    let (p, slice) = system::big_block(bytes, SLICE);
    if !p.is_null() {
        unsafe { *p.cast() = Head { size: bytes, slice } };
    }
    p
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
    #[cfg(feature = "testing")]
    if guard::is_on() {
        // nothing is used twice
        let p = if refused(bytes) { no_memory() } else { guard::get(small(bytes)) };
        if !p.is_null() {
            return p;
        }
        // its address space is used up after a terabyte: from then on blocks come from the usual place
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
        let i = s.free.partition_point(|x| x.size < size);
        if i < s.free.len() && s.free[i].size <= 3 * size {
            let x = s.free.remove(i);
            size = x.size;
            p = x.block.get();
            s.usage.kept -= size;
        }
        s.usage.in_use += size;
        s.usage.peak = s.usage.peak.max(s.usage.in_use + s.usage.kept);
    }
    let is_fresh = p.is_null();
    if is_fresh {
        give_way(size);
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
    trace::allocated(p, size, is_fresh);
    unsafe { p.add(HEAD) }
}

/// The same with nothing but zeros in it. If it is much, the system only puts memory there where somebody comes.
pub fn take_zeros(bytes: usize) -> *mut u8 {
    #[cfg(feature = "testing")]
    let is_usual = bytes < BIG || guard::is_on();
    #[cfg(not(feature = "testing"))]
    let is_usual = bytes < BIG;
    if is_usual || bytes > isize::MAX as usize / 2 {
        let p = take(bytes);
        unsafe { core::ptr::write_bytes(p, 0, bytes) };
        return p;
    }
    let size = (bytes + HEAD).next_multiple_of(64 << 10);
    let p = ask_for(size);
    {
        let mut s = store();
        s.usage.in_use += size;
        s.usage.peak = s.usage.peak.max(s.usage.in_use + s.usage.kept);
    }
    trace::allocated(p, size, true);
    unsafe { p.add(HEAD) }
}
/// From the system. Never null.
fn ask_for(size: usize) -> *mut u8 {
    give_way(size);
    let mut p = fresh(size);
    if p.is_null() {
        make_way();
        p = fresh(size);
    }
    if p.is_null() { no_memory() } else { p }
}

/// # Safety
/// `p` comes from `take(bytes)` or `take_zeros(bytes)` and nobody uses it any more.
pub unsafe fn give(p: *mut u8, bytes: usize) {
    if p.is_null() {
        return;
    }
    if bytes < BIG {
        return std::alloc::dealloc(p, small(bytes));
    }
    #[cfg(feature = "testing")]
    if guard::has(p) {
        return guard::give(p, small(bytes));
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
            let i = s.free.partition_point(|x| x.size <= size);
            s.returned += 1;
            let since = s.returned;
            s.free.insert(i, Free { size, block: Sent(block), since });
            s.usage.kept += size;
            trace::given_back(block, true);
            return;
        }
    }
    trace::given_back(block, false);
    each_piece(block, |x| release(&x));
}

/// Somebody needs so much that is not among the blocks that are kept. Whoever keeps all of them until the end has twice as much memory in use as
/// anybody needs: what has been waiting longest goes back to the system, as much as is asked for now.
fn give_way(bytes: usize) {
    let mut left = bytes;
    while left != 0 {
        let Some(x) = store().oldest() else { return };
        trace::no_longer_kept(x.size);
        unsafe { each_piece(x.block.get(), |piece| release(&piece)) };
        left = left.saturating_sub(x.size);
    }
}

/// Takes what nobody uses out of the store, for `release`: piece by piece, which allows several threads to share
/// the work.
pub fn drain() -> Vec<Piece> {
    let all = {
        let mut s = store();
        trace::no_longer_kept(s.usage.kept);
        s.usage.kept = 0;
        core::mem::take(&mut s.free)
    };
    let mut out = Vec::with_capacity(all.iter().map(|x| 1 + x.size / SLICE).sum());
    for x in all {
        unsafe { each_piece(x.block.get(), |piece| out.push(piece)) };
    }
    out
}
/// # Safety
/// `piece` comes from `drain` and is only released once.
pub unsafe fn release(piece: &Piece) {
    system::give_back(piece.0, piece.1);
}
/// Returns what nobody uses to the system.
pub fn trim() {
    for piece in drain() {
        unsafe { release(&piece) };
    }
}

/// The same for when there is none left: this needs none itself.
pub fn make_way() {
    // whoever has the lock may be the one that asks for this
    while let Ok(mut s) = STORE.try_lock() {
        let Some(x) = s.free.pop() else { return };
        s.usage.kept -= x.size;
        drop(s);
        trace::no_longer_kept(x.size);
        unsafe { each_piece(x.block.get(), |piece| release(&piece)) };
    }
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
                self.base.set(system::reserve(Self::SIZE));
            }
            let (base, used) = (self.base.get(), self.used.get());
            // when it is full to the last byte there is not even room for the head
            let room = (Self::SIZE - used).checked_sub(HEAD);
            if base.is_null() || room.is_none_or(|room| bytes > room) {
                return null_mut();
            }
            let end = (used + HEAD + bytes + 63) & !63;
            let there = self.there.get();
            if end > there {
                let more = end.next_multiple_of(4 << 20).min(Self::SIZE);
                if refused(bytes) || !system::commit(base.add(there), more - there) {
                    return null_mut();
                }
                trace::committed((more - there) as isize);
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
            trace::committed(-(self.there.get() as isize));
            unsafe { system::give_back(self.base.get(), Self::SIZE) };
        }
    }
}
/// A step of a task in an arena. What the thread takes from there while this lives is back when it goes away, in whatever order that has happened: the next
/// step uses the same memory. Without an arena this does nothing.
pub struct Stage(usize, PhantomData<*const ()>);
/// # Safety
/// Nothing that is taken while the result lives stays any longer.
pub unsafe fn stage() -> Stage {
    let arena = ARENA.get();
    Stage(if arena.is_null() { 0 } else { (*arena).used.get() }, PhantomData)
}
impl Drop for Stage {
    fn drop(&mut self) {
        let arena = ARENA.get();
        if !arena.is_null() {
            unsafe { (*arena).used.set(self.0) };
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

/// Whatever a step takes and in whatever order it comes back: the next one begins at the same place, and what was there before stays.
#[test]
fn steps_of_a_task() {
    let arena = Arena::default();
    let _use = unsafe { arena.enter() };
    let before = take(BIG);
    let from = arena.used.get();
    unsafe { before.write_bytes(7, BIG) };
    let mut places = Vec::new();
    for sizes in [[BIG, 3 * BIG], [5 * BIG, BIG]] {
        let _step = unsafe { stage() };
        let [a, b] = sizes.map(take);
        places.push(a);
        unsafe { a.write_bytes(1, sizes[0]) };
        // the first one first: that alone would leave a gap
        unsafe { give(a, sizes[0]) };
        assert!(arena.used.get() > from);
        unsafe { give(b, sizes[1]) };
    }
    assert!(arena.used.get() == from && places[0] == places[1]);
    assert!((0..BIG).all(|i| unsafe { *before.add(i) } == 7));
    unsafe { give(before, BIG) };
    assert_eq!(arena.used.get(), 0);
}
/// Without an arena a step is none.
#[test]
fn steps_without_an_arena() {
    let step = unsafe { stage() };
    let p = take(2 * BIG);
    drop(step);
    unsafe { give(p, 2 * BIG) };
}
/// What has been waiting longest goes first, not the largest or the smallest.
#[test]
fn who_goes_first() {
    let mut s = Store { free: Vec::new(), usage: Usage { in_use: 0, kept: 60, peak: 60 }, returned: 0 };
    for (size, since) in [(5, 3), (10, 1), (20, 4), (25, 2)] {
        s.free.push(Free { size, block: Sent(null_mut()), since });
    }
    let order: Vec<usize> = core::iter::from_fn(|| s.oldest().map(|x| x.size)).collect();
    assert_eq!((order, s.usage.kept), (vec![10, 25, 5, 20], 0));
}
/// When its last byte is taken, not even an empty block may lie behind it.
#[test]
fn an_arena_that_is_full() {
    let arena = Arena::default();
    let first = arena.take(Arena::SIZE - 2 * HEAD - 64);
    assert!(!first.is_null() && arena.take(65).is_null());
    assert!(!arena.take(64).is_null() && arena.used.get() == Arena::SIZE);
    for bytes in [0, 1, 1 << 20, Arena::SIZE] {
        assert!(arena.take(bytes).is_null(), "{bytes}");
    }
}
