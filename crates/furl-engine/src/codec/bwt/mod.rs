//! Burrows-Wheeler transform of one block, and its inverse.
//!
//! Contract
//!  - forward() computes the BWT of text[0, n) as if followed by a unique sentinel smaller than every byte. Of the n +
//!    1 rows of the sorted rotation matrix, the one whose last column holds the sentinel is left out, so the result has
//!    exactly n bytes.
//!  - The text is cut into `lanes` pieces of piece_size(n, lanes) bytes. starts[k] is the row (1 to n) of the suffix
//!    that begins at the first byte of piece k, or 0 when that piece is empty. starts[0] is the classic primary index.
//!    With these the inverse can rebuild all pieces independently.
//!  - Buffers need SLACK accessible bytes past their end. The text is never modified by forward().
mod block;
mod codes;
mod compact;
mod inverse;
mod scanner;
mod two_stage;
mod word_sort;
mod worker;

use core::arch::x86_64::*;
use core::sync::atomic::AtomicU32;
use core::sync::atomic::Ordering::{Acquire, Release};

use windows_sys::Win32::System::Threading::{INFINITE, WaitOnAddress, WakeByAddressAll};

pub use inverse::{InverseJob, inverse, plausible};

use crate::base::memory;
use crate::base::pool::cancel_point;

pub const MAX_BLOCK: usize = 1 << 24; // 16 MB
pub const MAX_LANES: usize = 256;

/// The tests also use a build that checks the order of every bucket, and in which the limits are so low that code for
/// rare situations, like buckets that are too large, runs all the time.
const CHECKS: bool = cfg!(feature = "bwt-checks");

/// Bytes per piece: always even, because the inverse produces two bytes per step.
pub const fn piece_size(n: usize, lanes: usize) -> usize {
    (n.div_ceil(lanes) + 1) & !1
}

/// Page-aligned scratch memory that only ever grows, so steady-state use does not allocate.
pub struct Workspace {
    data: *mut u8,
    size: usize,
}
unsafe impl Send for Workspace {}
unsafe impl Sync for Workspace {}
impl Default for Workspace {
    fn default() -> Self {
        Self { data: core::ptr::null_mut(), size: 0 }
    }
}
const PAGE: usize = 4096;
impl Workspace {
    /// At least `bytes` bytes; earlier contents are lost when it has to grow.
    fn reserve(&mut self, bytes: usize) -> *mut u8 {
        let bytes = bytes + PAGE;
        if bytes > self.size {
            self.release();
            self.data = memory::take(bytes);
            self.size = bytes;
        }
        let place = self.data as usize;
        self.data.wrapping_add(place.next_multiple_of(PAGE) - place)
    }
    pub fn release(&mut self) {
        unsafe { memory::give(self.data, self.size) };
        self.data = core::ptr::null_mut();
        self.size = 0;
    }
}
impl Drop for Workspace {
    fn drop(&mut self) {
        self.release();
    }
}

#[inline(always)]
unsafe fn prefetch<T>(p: *const T) {
    _mm_prefetch::<_MM_HINT_T0>(p.cast());
}
#[inline(always)]
unsafe fn prefetch_write<T>(p: *const T) {
    _mm_prefetch::<_MM_HINT_ET0>(p.cast());
}

/// Waits for a value: spins for a moment, then sleeps on it.
fn wait_until(variable: &AtomicU32, good: impl Fn(u32) -> bool) {
    loop {
        let mut value = variable.load(Acquire);
        for _ in 0..4000 {
            if good(value) {
                return;
            }
            _mm_pause();
            value = variable.load(Acquire);
        }
        if good(value) {
            return;
        }
        unsafe { WaitOnAddress(variable.as_ptr().cast(), (&raw const value).cast(), 4, INFINITE) };
    }
}
fn tell(variable: &AtomicU32, value: u32) {
    variable.store(value, Release);
    unsafe { WakeByAddressAll(variable.as_ptr().cast()) };
}

/// Tells which piece of the text, if any, begins at a position, without a division.
#[derive(Clone, Copy)]
struct PieceFinder {
    size: u32,
    inverse: u64,
}
impl PieceFinder {
    fn new(size: usize) -> Self {
        Self { size: size as u32, inverse: u64::MAX / size as u64 + 1 }
    }
    /// Index of the piece starting at `pos`.
    #[inline(always)]
    fn at(&self, pos: u32) -> Option<u32> {
        let k = (u128::from(pos) * u128::from(self.inverse) >> 64) as u64;
        (k * u64::from(self.size) == u64::from(pos)).then_some(k as u32)
    }
}

/// Whether the two-stage sort is the right one: in small blocks its tables and queues cost more than they bring, and
/// helpers even more so. With checks also for tiny blocks, so that it gets something to do.
fn is_large(n: usize) -> bool {
    if CHECKS { n >= 2 && n % 16 != 3 } else { n >= 1 << 17 }
}
fn is_worth_sharing(n: usize) -> bool {
    n >= if CHECKS { 2 } else { 1 << 18 }
}

/// Proves the result right in linear time: walking the last-to-first mapping from the sentinel's row must spell the
/// text backwards and end in row starts[0]. Only the transform of the text has this property.
unsafe fn check_transform(text: *const u8, n: usize, bwt: *const u8, starts: &[u32]) {
    if !CHECKS {
        return;
    }
    let primary = starts[0] as usize;
    let last_column = |row: usize| usize::from(*bwt.add(row - usize::from(row > primary)));
    let mut right = primary >= 1 && primary <= n;
    if right {
        let (mut left, mut next) = (vec![0u32; n + 1], [0u32; 257]);
        for i in 0..n {
            next[usize::from(*bwt.add(i)) + 1] += 1;
        }
        next[0] = 1;
        for c in 1..257 {
            next[c] += next[c - 1];
        }
        for row in 0..=n {
            if row != primary {
                let to = &mut next[last_column(row)];
                left[row] = *to;
                *to += 1;
            }
        }
        let pieces = PieceFinder::new(piece_size(n, starts.len()));
        let mut row = 0;
        for i in (0..n).rev() {
            right = right && row != primary && last_column(row) == usize::from(*text.add(i));
            if !right {
                break;
            }
            row = left[row] as usize;
            if let Some(k) = pieces.at(i as u32) {
                right &= starts[k as usize] as usize == row;
            }
        }
        right &= row == primary;
    }
    assert!(right, "BWT is wrong, n = {n}, lanes = {}", starts.len());
}

/// Fills out[0, n) and `starts`, one for each lane.
///
/// # Safety
/// text[0, n) can be read and out[0, n) written, both with SLACK bytes behind.
pub unsafe fn forward(text: *const u8, n: usize, out: *mut u8, starts: &mut [u32], ws: &mut Workspace) {
    assert!(n <= MAX_BLOCK && (1..=MAX_LANES).contains(&starts.len()));
    starts.fill(0);
    if n == 0 {
        return;
    }
    cancel_point();
    if is_large(n) {
        if two_stage::two_stage(text, n, out, starts, ws.reserve(two_stage::memory(n, 1))) {
            return check_transform(text, n, out, starts);
        }
        starts.fill(0);
        cancel_point(); // perhaps it gave up for that
    }
    compact::sort(text, n, out, starts, ws.reserve(compact::memory(n)));
    check_transform(text, n, out, starts);
}

/// The same transform by several threads. With four of them a block is ready in about half the time, and since fewer
/// blocks are under way at once, all together take less memory. More than eight do not help.
///
/// ```ignore
/// let job = ForwardJob::new(text, n, out, starts, ws, 4);
/// pool.each(4, |_| job.work());
/// job.finish();
/// ```
///
/// The constructor does the first two to three percent of the work. `work()` takes part until there is nothing left for
/// this thread; one of the threads stays until the end. It does not matter when the threads come, or whether they do:
/// the others, even a single one, complete the job. They should share an L3 cache.
///
/// With enough blocks for all threads, a block for each thread gives the most throughput. This is for when there are
/// not, or when a block has to be ready soon. Blocks below 256 KB are left to `finish()`.
pub struct ForwardJob<'a> {
    text: *const u8,
    n: usize,
    out: *mut u8,
    starts: &'a mut [u32],
    ws: &'a mut Workspace,
    sort: Option<Box<two_stage::SharedSort>>,
}
unsafe impl Sync for ForwardJob<'_> {}
unsafe impl Send for ForwardJob<'_> {}
impl<'a> ForwardJob<'a> {
    /// # Safety
    /// As for `forward()`, as long as this lives.
    pub unsafe fn new(
        text: *const u8, n: usize, out: *mut u8, starts: &'a mut [u32], ws: &'a mut Workspace, threads: usize,
    ) -> Self {
        assert!(n <= MAX_BLOCK && (1..=MAX_LANES).contains(&starts.len()));
        let mut sort = None;
        if threads >= 2 && is_worth_sharing(n) {
            starts.fill(0);
            let room = ws.reserve(two_stage::memory(n, threads));
            sort = Some(two_stage::SharedSort::new(text, n, out, starts, room, threads));
        }
        Self { text, n, out, starts, ws, sort }
    }
    /// May be called by up to `threads` threads, each one once. More calls return at once.
    pub fn work(&self) {
        if let Some(sort) = &self.sort {
            unsafe { sort.work() };
        }
    }
    /// To be called when all calls of `work()` have returned. Then the transform is complete.
    pub fn finish(self) {
        self.work(); // in case that nobody has come
        unsafe {
            if self.sort.is_some_and(|s| s.succeeded()) {
                return check_transform(self.text, self.n, self.out, self.starts);
            }
            forward(self.text, self.n, self.out, self.starts, self.ws);
        }
    }
}
