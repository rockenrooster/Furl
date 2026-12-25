//! The normal heap, and lists that can become large.
//!
//! When the heap of a Rust program has nothing left for whatever little thing, the program ends, and what it was making
//! stays behind half done. This heap has something put by for that case: first go the blocks that `memory` only keeps
//! for later, then a reserve. From then on memory is `short()`: the pool and the longer loops give up, as if a request
//! of their own had failed. The next job lays in a new reserve.
//!
//! That is good for small things only. Lists that can become large, and grow with the number of files or the size of a
//! block, have to use what is in here instead of `Vec::push()` and the like. If there is no memory they unwind with
//! `NoMemory`, as `memory::take()` does. The fuzzer finds those that forget it.
use core::cell::Cell;
use core::hash::{BuildHasher, Hash};
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::{HashMap, HashSet, VecDeque};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree,
};

use super::memory::{self, no_memory};
use super::{Fault, Res, likely};

/// What the threads may still need until all of them have noticed.
const RESERVE: usize = 8 << 20;
static RESERVED: AtomicPtr<u8> = AtomicPtr::new(null_mut());
static SHORT: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Whether whoever asks can deal with a refusal.
    static PREPARED: Cell<bool> = const { Cell::new(false) };
}

/// Whether the reserve had to be used. Whoever works should let go of everything.
#[inline(always)]
pub fn short() -> bool {
    SHORT.load(Ordering::Relaxed)
}
/// Leaves the task if that is so.
#[inline(always)]
pub fn check() {
    if short() {
        no_memory();
    }
}
/// Before a job begins. An error if there is not even memory for that.
pub fn lay_in() -> Res {
    if !short() && !RESERVED.load(Ordering::Relaxed).is_null() {
        return Ok(());
    }
    let p: *mut u8 = unsafe { VirtualAlloc(null(), RESERVE, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE).cast() };
    if p.is_null() {
        return Err(Fault::NoMemory);
    }
    SHORT.store(false, Ordering::Release);
    free_reserve(RESERVED.swap(p, Ordering::AcqRel));
    Ok(())
}
fn free_reserve(p: *mut u8) {
    if !p.is_null() {
        unsafe { VirtualFree(p.cast(), 0, MEM_RELEASE) };
    }
}

struct Heap;
#[global_allocator]
static HEAP: Heap = Heap;

#[inline(always)]
fn get(_size: usize, ask: impl Fn() -> *mut u8) -> *mut u8 {
    #[cfg(feature = "testing")]
    if testing::refused(_size) {
        return if PREPARED.try_with(Cell::get).unwrap_or(false) { null_mut() } else { use_reserve(&ask) };
    }
    let p = ask();
    if likely(!p.is_null()) { p } else { insist(&ask) }
}
#[cold]
#[inline(never)]
fn insist(ask: &dyn Fn() -> *mut u8) -> *mut u8 {
    memory::make_way();
    let p = ask();
    if !p.is_null() || PREPARED.try_with(Cell::get).unwrap_or(false) { p } else { use_reserve(ask) }
}
#[cold]
fn use_reserve(ask: &dyn Fn() -> *mut u8) -> *mut u8 {
    SHORT.store(true, Ordering::Relaxed);
    free_reserve(RESERVED.swap(null_mut(), Ordering::AcqRel));
    ask()
}

unsafe impl GlobalAlloc for Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        get(l.size(), || unsafe { System.alloc(l) })
    }
    unsafe fn alloc_zeroed(&self, l: Layout) -> *mut u8 {
        get(l.size(), || unsafe { System.alloc_zeroed(l) })
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, size: usize) -> *mut u8 {
        get(size, || unsafe { System.realloc(p, l, size) })
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
}

pub(crate) fn save_prepared() -> bool {
    PREPARED.try_with(Cell::get).unwrap_or(false)
}
pub(crate) fn restore_prepared(before: bool) {
    let _ = PREPARED.try_with(|p| p.set(before));
}
/// Calls f, which asks for memory and can deal with a refusal, but never unwinds.
pub fn prepared<R>(f: impl FnOnce() -> R) -> R {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            PREPARED.set(self.0);
        }
    }
    let _restore = Restore(PREPARED.replace(true));
    f()
}
fn or_unwind<E>(f: impl FnOnce() -> Result<(), E>) {
    if prepared(f).is_err() {
        no_memory();
    }
}

/// What lists that can become large grow with.
pub trait Roomy<T> {
    /// For so many more; keeps some for later, as `Vec::reserve()` does.
    fn make_room(&mut self, more: usize);
    /// No more than that.
    fn make_room_exactly(&mut self, more: usize);
    fn add(&mut self, x: T);
    fn add_all(&mut self, all: &[T])
    where
        T: Copy;
    fn add_each(&mut self, all: impl IntoIterator<Item = T>);
    /// Makes it as long as that, with copies of x at the end if it was shorter.
    fn stretch(&mut self, n: usize, x: T)
    where
        T: Clone;
}
impl<T> Roomy<T> for Vec<T> {
    #[inline(always)]
    fn make_room(&mut self, more: usize) {
        if more > self.capacity() - self.len() {
            grow(self, more);
        }
    }
    fn make_room_exactly(&mut self, more: usize) {
        or_unwind(|| self.try_reserve_exact(more));
    }
    #[inline(always)]
    fn add(&mut self, x: T) {
        self.make_room(1);
        // `push()` would look at the room once more, and this is for inner loops as well
        unsafe {
            self.as_mut_ptr().add(self.len()).write(x);
            self.set_len(self.len() + 1);
        }
    }
    #[inline]
    fn add_all(&mut self, all: &[T])
    where
        T: Copy,
    {
        self.make_room(all.len());
        self.extend_from_slice(all);
    }
    fn add_each(&mut self, all: impl IntoIterator<Item = T>) {
        let all = all.into_iter();
        self.make_room(all.size_hint().0);
        all.for_each(|x| self.add(x));
    }
    fn stretch(&mut self, n: usize, x: T)
    where
        T: Clone,
    {
        self.make_room(n.saturating_sub(self.len()));
        self.resize(n, x);
    }
}

#[cold]
#[inline(never)]
fn grow<T>(list: &mut Vec<T>, more: usize) {
    or_unwind(|| list.try_reserve(more));
}

/// An empty list with room for so many.
pub fn list<T>(n: usize) -> Vec<T> {
    let mut v = Vec::new();
    v.make_room_exactly(n);
    v
}
/// `vec![0; n]`: the system has zeros ready, and the memory is only there as far as it is used.
pub fn zeros<T: super::Plain>(n: usize) -> Vec<T> {
    let l = Layout::array::<T>(n).unwrap_or_else(|_| no_memory());
    if l.size() == 0 {
        if size_of::<T>() == 0 && n > isize::MAX as usize {
            no_memory();
        }
        if n == 0 {
            return Vec::new();
        }
        return unsafe { Vec::from_raw_parts(core::ptr::NonNull::<T>::dangling().as_ptr(), n, n) };
    }
    let p = prepared(|| unsafe { std::alloc::alloc_zeroed(l) });
    if p.is_null() {
        no_memory();
    }
    // this is how a Vec of that capacity comes into being, and zeros are a value of all plain types
    unsafe { Vec::from_raw_parts(p.cast(), n, n) }
}
/// `vec![x; n]`
pub fn filled<T: Clone>(x: T, n: usize) -> Vec<T> {
    let mut v = list(n);
    v.resize(n, x);
    v
}
pub fn copy_of<T: Copy>(all: &[T]) -> Vec<T> {
    let mut v = list(all.len());
    v.extend_from_slice(all);
    v
}
/// `collect()`
pub fn gather<T>(all: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut v = Vec::new();
    v.add_each(all);
    v
}
/// `concat()`
pub fn joined<T: Copy>(parts: &[Vec<T>]) -> Vec<T> {
    let mut v = list(parts.iter().map(Vec::len).sum());
    parts.iter().for_each(|p| v.extend_from_slice(p));
    v
}
/// `sort_by_key()`, which keeps the order of equals. That takes memory.
pub fn sort_by_key<T, K: Ord>(all: &mut Vec<T>, mut key: impl FnMut(&T) -> K) {
    let mut keyed = gather(all.drain(..).enumerate().map(|(i, x)| (key(&x), i, x)));
    keyed.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    all.extend(keyed.into_iter().map(|x| x.2));
}
/// `push_back()`
pub fn enqueue<T>(queue: &mut VecDeque<T>, x: T) {
    if queue.len() == queue.capacity() {
        or_unwind(|| queue.try_reserve(1));
    }
    queue.push_back(x);
}

pub trait RoomyTable {
    /// For one more.
    fn make_room(&mut self);
}
impl<K: Eq + Hash, V, S: BuildHasher> RoomyTable for HashMap<K, V, S> {
    #[inline]
    fn make_room(&mut self) {
        if self.len() == self.capacity() {
            or_unwind(|| self.try_reserve(1));
        }
    }
}
impl<K: Eq + Hash, S: BuildHasher> RoomyTable for HashSet<K, S> {
    #[inline]
    fn make_room(&mut self) {
        if self.len() == self.capacity() {
            or_unwind(|| self.try_reserve(1));
        }
    }
}

/// `Box::default()`
pub fn boxed<T: Default>() -> Box<T> {
    let mut b = room_for_one::<T>(|l| unsafe { std::alloc::alloc(l) });
    // made where it is going to be, or it would need as much of the stack
    b.write(T::default());
    unsafe { b.assume_init() }
}
/// A big thing for which zeros are fine: it comes into being where it is going to stay.
///
/// # Safety
/// Zeros are a value of `T`.
pub unsafe fn zeroed<T>() -> Box<T> {
    room_for_one::<T>(|l| unsafe { std::alloc::alloc_zeroed(l) }).assume_init()
}
fn room_for_one<T>(ask: impl FnOnce(Layout) -> *mut u8) -> Box<core::mem::MaybeUninit<T>> {
    let layout = Layout::new::<T>();
    if layout.size() == 0 {
        return Box::new_uninit();
    }
    let p = prepared(|| ask(layout));
    if p.is_null() {
        no_memory();
    }
    unsafe { Box::from_raw(p.cast()) }
}

/// What the fuzzer turns: requests of the engine that the heap refuses. And what it looks for: those for which nobody is
/// prepared although they are large.
#[cfg(feature = "testing")]
pub mod testing {
    use core::cell::Cell;
    use std::collections::BTreeSet;
    use std::sync::{Mutex, OnceLock};

    use super::PREPARED;

    /// With whether somebody is prepared for it.
    pub static REFUSE: OnceLock<fn(usize, bool) -> bool> = OnceLock::new();
    pub static CARELESS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
    /// Names of files take almost 100 KB at most.
    const LARGE: usize = 128 << 10;

    thread_local! {
        /// How many `attempt()` this thread is in: whether it works for the engine.
        static DEPTH: Cell<u32> = const { Cell::new(0) };
        static BUSY: Cell<bool> = const { Cell::new(false) };
    }
    pub struct Inside;
    pub fn inside() -> Inside {
        DEPTH.set(DEPTH.get() + 1);
        Inside
    }
    impl Drop for Inside {
        fn drop(&mut self) {
            DEPTH.set(DEPTH.get() - 1);
        }
    }

    pub(super) fn refused(size: usize) -> bool {
        if DEPTH.get() == 0 || BUSY.get() {
            return false;
        }
        if size >= LARGE && !PREPARED.get() {
            BUSY.set(true);
            let mut all = CARELESS.lock().unwrap();
            if all.len() < 100 {
                let trace = std::backtrace::Backtrace::force_capture().to_string();
                let mut lines = trace.lines().map(str::trim).skip_while(|l| !l.contains("furl_engine::"));
                let lines = lines.by_ref().filter(|l| !l.contains("base::heap::") && !l.contains("heap.rs"));
                all.insert(lines.take(4).collect::<Vec<_>>().join(" "));
            }
            drop(all);
            BUSY.set(false);
        }
        REFUSE.get().is_some_and(|f| f(size, PREPARED.get()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::memory::NoMemory;

    fn gives_up<R>(f: impl FnOnce() -> R) -> bool {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        r.is_err_and(|why| why.is::<NoMemory>())
    }

    #[test]
    fn too_much_is_an_ordinary_error() {
        const TOO_MUCH: usize = 1 << 50;
        assert!(gives_up(|| list::<u8>(TOO_MUCH)));
        assert!(gives_up(|| list::<u64>(usize::MAX)));
        assert!(gives_up(|| filled(1u8, TOO_MUCH)));
        assert!(gives_up(|| vec![1u8].make_room(TOO_MUCH)));
        assert!(gives_up(|| vec![1u8].stretch(TOO_MUCH, 0)));
        assert!(!PREPARED.get());
    }
    #[test]
    fn lists_are_what_they_should_be() {
        let mut v = list(3);
        (0..1000u32).for_each(|i| v.add(i));
        v.add_all(&[7, 8]);
        v.stretch(1005, 9);
        assert_eq!((v.len(), v[999], &v[1000..]), (1005, 999, &[7, 8, 9, 9, 9][..]));
        v.stretch(2, 9);
        assert_eq!(v, [0, 1]);
        assert_eq!(gather((0..5).filter(|x| x % 2 == 0)), [0, 2, 4]);
        assert_eq!(joined(&[vec![1, 2], Vec::new(), vec![3]]), [1, 2, 3]);
        assert_eq!((filled('x', 2), copy_of(b"abc")), (vec!['x'; 2], b"abc".to_vec()));
        let mut names = vec!["pear", "fig", "plum", "nut", "kiwi"];
        sort_by_key(&mut names, |x| x.len());
        assert_eq!(names, ["fig", "nut", "pear", "plum", "kiwi"]);
        let mut queue = VecDeque::new();
        (0..100).for_each(|i| enqueue(&mut queue, i));
        assert!(queue.into_iter().eq(0..100));
    }
    #[test]
    fn boxes() {
        struct Big([u64; 100_000], Vec<u8>);
        impl Default for Big {
            fn default() -> Self {
                Self([5; 100_000], vec![1])
            }
        }
        let b = boxed::<Big>();
        assert!(b.0.iter().all(|&x| x == 5) && b.1 == [1]);
        assert!(unsafe { zeroed::<[u32; 50_000]>() }.iter().all(|&x| x == 0));
        _ = (boxed::<()>(), unsafe { zeroed::<()>() });
    }
    #[test]
    fn the_reserve_comes_back() {
        lay_in().unwrap();
        assert!(!RESERVED.load(Ordering::Relaxed).is_null());
        lay_in().unwrap();
    }
    #[test]
    fn prepared_restores_on_unwind_and_zst_zeros_len() {
        assert!(!PREPARED.get());
        let _ = std::panic::catch_unwind(|| prepared(|| panic!("boom")));
        assert!(!PREPARED.get());
        let z: Vec<[u8; 0]> = zeros(7);
        assert_eq!(z.len(), 7);
    }
}
