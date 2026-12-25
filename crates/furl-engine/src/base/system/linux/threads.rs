//! Threads of Linux.
use core::ptr::null;
use core::sync::atomic::AtomicU32;

use libc::{
    CLOCK_THREAD_CPUTIME_ID, FUTEX_PRIVATE_FLAG, FUTEX_WAIT, FUTEX_WAKE, SYS_futex, clock_gettime, syscall, timespec,
};

/// Sleeps until somebody calls `wake_all()` for this place, unless something else than `value` stands there by now. It may wake up for no
/// reason.
pub fn sleep_on(place: &AtomicU32, value: u32) {
    unsafe { syscall(SYS_futex, place.as_ptr(), FUTEX_WAIT | FUTEX_PRIVATE_FLAG, value, null::<timespec>()) };
}
/// Nobody looks at what stands there: it may be gone already.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub fn wake_all(place: *const AtomicU32) {
    unsafe { syscall(SYS_futex, place, FUTEX_WAKE | FUTEX_PRIVATE_FLAG, i32::MAX) };
}

/// Only administrators may give a thread a higher priority than others.
pub fn raise_priority() {}

/// How long the calling thread has been running, in units of its own ...
pub fn thread_time() -> u64 {
    let mut t = timespec { tv_sec: 0, tv_nsec: 0 };
    unsafe { clock_gettime(CLOCK_THREAD_CPUTIME_ID, &mut t) };
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}
/// ... and how many of these are a millisecond.
pub struct ThreadClock;
impl ThreadClock {
    pub fn new() -> Self {
        Self
    }
    pub fn per_millisecond(&self) -> f64 {
        1e6
    }
}
