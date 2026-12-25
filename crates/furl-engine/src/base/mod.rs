//! Small shared vocabulary: unaligned loads, bit helpers, aligned scratch buffers. The modules below it hold what
//! has to do with memory, threads and processors.
pub mod agenda;
pub mod aside;
pub mod bytes;
pub mod disk;
pub mod hash;
pub mod heap;
pub mod memory;
pub mod per_thread;
pub mod pool;
pub mod processor;
pub mod topology;
pub mod trace;

use core::cell::UnsafeCell;
use core::ops::{Deref, DerefMut};
use std::path::PathBuf;

use crate::{Errc, Error};

/// Bytes past the end of every codec buffer that may be read or written (never relied on for content).
pub const SLACK: usize = 64;

#[inline(always)]
pub unsafe fn load<T: Copy>(p: *const u8) -> T {
    p.cast::<T>().read_unaligned()
}
#[inline(always)]
pub unsafe fn store<T: Copy>(p: *mut u8, v: T) {
    p.cast::<T>().write_unaligned(v)
}

/// Index of the highest set bit; 0 for 0 and 1.
#[inline(always)]
pub const fn log2_floor(x: u32) -> u32 {
    31 ^ (x | 1).leading_zeros()
}

/// Tells the compiler that this happens rarely.
#[cold]
#[inline(always)]
pub const fn cold() {}
#[inline(always)]
pub const fn likely(b: bool) -> bool {
    if !b {
        cold();
    }
    b
}
#[inline(always)]
pub const fn unlikely(b: bool) -> bool {
    if b {
        cold();
    }
    b
}

/// Why something inside the engine came to an end before it was done.
#[derive(Debug, Clone)]
pub enum Fault {
    /// The caller has asked for it.
    Cancelled,
    /// Data cannot be decoded.
    Damaged,
    /// Memory that stands for a file could not be read or written because the disk failed.
    DiskFailed,
    NoMemory,
    Error(Box<Error>),
}
pub type Res<T = ()> = Result<T, Fault>;

impl From<Error> for Fault {
    fn from(e: Error) -> Self {
        Fault::Error(Box::new(e))
    }
}
impl From<Errc> for Fault {
    fn from(code: Errc) -> Self {
        Error::from(code).into()
    }
}
impl Fault {
    /// Keeps the first one that comes, unless a later one says more: what cannot be read looks damaged to others.
    pub fn keep(first: &mut Option<Fault>, e: Fault) {
        if first.is_none()
            || (matches!(first, Some(Fault::Damaged)) && matches!(e, Fault::Error(_) | Fault::DiskFailed))
        {
            *first = Some(e);
        }
    }
    /// What the caller of the engine gets to see. `path`: of the archive.
    pub fn into_error(self, path: &std::path::Path) -> Error {
        let of_archive = |code| Error { code, path: path.to_path_buf(), ..Default::default() };
        match self {
            Fault::Cancelled => Errc::Cancelled.into(),
            Fault::Damaged => of_archive(Errc::Corrupt),
            Fault::DiskFailed => {
                Error { code: Errc::Io, detail: "The disk failed.".into(), path: PathBuf::new(), os_code: 0 }
            }
            Fault::NoMemory => of_archive(Errc::OutOfMemory),
            Fault::Error(e) => *e,
        }
    }
}

/// Types for which any pattern of bits is a value.
pub unsafe trait Plain: Copy + 'static {}
macro_rules! plain {
    ($($t:ty),*) => { $(unsafe impl Plain for $t {})* };
}
plain!(u8, u16, u32, u64, usize, i8, i16, i32, i64, f32);
unsafe impl<T: Plain, const N: usize> Plain for [T; N] {}

/// Growable, 64-byte aligned memory for which nobody pays until it is used: what is in it at first is
/// whatever was there before. Keeps its capacity so steady state does not allocate.
///
/// There are `SLACK` more bytes behind its end.
pub struct Buffer<T: Plain> {
    data: *mut T,
    size: usize,
    capacity: usize,
}
unsafe impl<T: Plain + Send> Send for Buffer<T> {}
unsafe impl<T: Plain + Sync> Sync for Buffer<T> {}

impl<T: Plain> Buffer<T> {
    pub const fn new() -> Self {
        Self { data: core::ptr::null_mut(), size: 0, capacity: 0 }
    }
    pub fn with_size(n: usize) -> Self {
        let mut b = Self::new();
        b.resize(n);
        b
    }
    pub fn copy_of(what: &[T]) -> Self {
        let mut b = Self::with_size(what.len());
        b.copy_from_slice(what);
        b
    }
    const fn bytes_for(n: usize) -> usize {
        let size = size_of::<T>();
        if size != 0 {
            let max_n = (isize::MAX as usize) / size;
            assert!(n <= max_n, "buffer size overflow");
        }
        let Some(bytes) = n.checked_mul(size) else { panic!("buffer size overflow") };
        let Some(total) = bytes.checked_add(SLACK) else { panic!("buffer size overflow") };
        total
    }
    fn checked_bytes_for(n: usize) -> usize {
        let size = size_of::<T>();
        let max_n = if size == 0 { isize::MAX as usize } else { (isize::MAX as usize) / size };
        if n > max_n {
            memory::no_memory();
        }
        match n.checked_mul(size).and_then(|b| b.checked_add(SLACK)) {
            Some(total) => total,
            None => memory::no_memory(),
        }
    }
    /// Contents are lost when it has to grow.
    pub fn resize(&mut self, n: usize) {
        if n > self.capacity {
            let bytes = Self::checked_bytes_for(n);
            self.release();
            self.data = memory::take(bytes).cast();
            self.capacity = n;
        }
        self.size = n;
    }
    /// Contents are kept.
    pub fn grow(&mut self, n: usize) {
        if n > self.capacity {
            let grown = self.capacity.saturating_add(self.capacity / 2);
            let capacity = n.max(grown);
            let p: *mut T = memory::take(Self::checked_bytes_for(capacity)).cast();
            let keep = self.size;
            if keep != 0 {
                unsafe { core::ptr::copy_nonoverlapping(self.data, p, keep) };
            }
            self.release();
            self.data = p;
            self.capacity = capacity;
        }
        self.size = n;
    }
    pub fn release(&mut self) {
        if !self.data.is_null() {
            unsafe { memory::give(self.data.cast(), Self::bytes_for(self.capacity)) };
        }
        self.data = core::ptr::null_mut();
        self.size = 0;
        self.capacity = 0;
    }
    #[inline(always)]
    pub const fn ptr(&self) -> *const T {
        self.data
    }
    #[inline(always)]
    pub const fn mut_ptr(&mut self) -> *mut T {
        self.data
    }
    #[inline(always)]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }
    pub fn fill_with_zeros(&mut self) {
        if self.size != 0 {
            unsafe { core::ptr::write_bytes(self.data.cast::<u8>(), 0, self.size * size_of::<T>()) };
        }
    }
}
impl<T: Plain> Drop for Buffer<T> {
    fn drop(&mut self) {
        self.release();
    }
}
impl<T: Plain> Default for Buffer<T> {
    fn default() -> Self {
        Self::new()
    }
}
impl<T: Plain> Deref for Buffer<T> {
    type Target = [T];
    #[inline(always)]
    fn deref(&self) -> &[T] {
        if self.size == 0 {
            return &[];
        }
        unsafe { core::slice::from_raw_parts(self.data, self.size) }
    }
}
impl<T: Plain> DerefMut for Buffer<T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut [T] {
        if self.size == 0 {
            return &mut [];
        }
        unsafe { core::slice::from_raw_parts_mut(self.data, self.size) }
    }
}
impl Buffer<u8> {
    /// Clears the bytes behind the end that codecs may read.
    pub fn clear_slack(&mut self) {
        if !self.data.is_null() {
            unsafe { core::ptr::write_bytes(self.data.add(self.size), 0, SLACK) };
        }
    }
}

/// Elements of a slice that several threads work on, each on different ones.
pub struct Apart<'a, T> {
    data: *mut T,
    size: usize,
    of: core::marker::PhantomData<&'a mut [T]>,
}
unsafe impl<T: Send> Send for Apart<'_, T> {}
unsafe impl<T: Send> Sync for Apart<'_, T> {}
impl<T> Clone for Apart<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T> Copy for Apart<'_, T> {}
impl<'a, T> Apart<'a, T> {
    pub fn new(all: &'a mut [T]) -> Self {
        Self { data: all.as_mut_ptr(), size: all.len(), of: core::marker::PhantomData }
    }
    pub fn len(&self) -> usize {
        self.size
    }
    pub fn is_empty(&self) -> bool {
        self.size == 0
    }
    /// # Safety
    /// Nobody else uses the same element at the same time.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn at(&self, i: usize) -> &'a mut T {
        assert!(i < self.size);
        &mut *self.data.add(i)
    }
    /// # Safety
    /// Nobody else uses the same elements at the same time.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn part(&self, begin: usize, size: usize) -> &'a mut [T] {
        assert!(begin <= self.size && size <= self.size - begin);
        core::slice::from_raw_parts_mut(self.data.add(begin), size)
    }
}

/// Something that goes from thread to thread at times that they know by other means, like a counter that has come down to
/// zero.
#[derive(Default)]
pub struct Handed<T>(UnsafeCell<T>);
unsafe impl<T: Send> Sync for Handed<T> {}
impl<T> Handed<T> {
    pub const fn new(x: T) -> Self {
        Self(UnsafeCell::new(x))
    }
    /// # Safety
    /// Nobody else uses it at the same time.
    #[allow(clippy::mut_from_ref)]
    pub unsafe fn get(&self) -> &mut T {
        &mut *self.0.get()
    }
    /// # Safety
    /// Others may look at it as well, but nobody changes it at the same time.
    pub unsafe fn see(&self) -> &T {
        &*self.0.get()
    }
}

/// A pointer that may travel to other threads. Whoever sends it knows why that is right.
#[derive(Clone, Copy)]
pub struct Sent<T>(pub T);
unsafe impl<T> Send for Sent<T> {}
unsafe impl<T> Sync for Sent<T> {}
impl<T: Copy> Sent<T> {
    #[inline(always)]
    pub fn get(&self) -> T {
        self.0
    }
}

#[cfg(test)]
mod buffer_overflow_tests {
    use super::*;

    #[test]
    fn buffer_rejects_overflow_and_huge_zst() {
        let r1 = std::panic::catch_unwind(|| Buffer::<u64>::with_size((1usize << 61) + 1));
        assert!(r1.is_err_and(|e| e.is::<memory::NoMemory>()));
        let r2 = std::panic::catch_unwind(|| Buffer::<[u8; 0]>::with_size(usize::MAX));
        assert!(r2.is_err_and(|e| e.is::<memory::NoMemory>()));
    }
}
