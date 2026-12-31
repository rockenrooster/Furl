//! How much this process stands in the way of others.
use libc::{PRIO_PROCESS, SYS_ioprio_set, setpriority, syscall};

use crate::Rank;

/// This process takes the processor and the disk only while nobody else wants them. Here it only counts for the calling thread and those that it starts later on, and nobody but an administrator
/// can take it back: so it is something to begin with.
pub fn run_in_background(on: bool) {
    if on {
        set_priority(Rank::Lowest, Rank::Lowest);
    }
}
/// The same for each of the two.
pub fn set_priority(processor: Rank, disk: Rank) {
    const OF_PROCESS: i32 = 1;
    // when idle, or the last one and the usual one of those that take turns
    let class = match disk {
        Rank::Lowest => 3 << 13,
        Rank::Low => 2 << 13 | 7,
        Rank::Normal => 2 << 13 | 4,
    };
    let nice = match processor {
        Rank::Lowest => 19,
        Rank::Low => 10,
        Rank::Normal => 0,
    };
    unsafe {
        setpriority(PRIO_PROCESS, 0, nice);
        syscall(SYS_ioprio_set, OF_PROCESS, 0, class);
    }
}

/// Every desktop has its own way to say that here, and servers do not sleep.
pub fn stay_awake(_: bool) {}
