//! How much this process stands in the way of others.
use core::ffi::c_void;
use core::mem::transmute;
use std::sync::{Mutex, OnceLock};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows_sys::Win32::System::Power::{ES_CONTINUOUS, ES_SYSTEM_REQUIRED, SetThreadExecutionState};
use windows_sys::Win32::System::Threading::*;
use windows_sys::{s, w};

use crate::Rank;
use crate::base::pool::lock;

/// What Windows goes by when several processes want the same thing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Urgency {
    processor: u32,
    disk: u32,
    /// Whose pages go first when memory runs short, and what lies around of the files that have been read.
    memory: u32,
}
/// A higher number is more urgent: 2 is usual, 0 waits until the disk has nothing else to do.
type Ask = unsafe extern "system" fn(HANDLE, i32, *mut u32, u32, *mut u32) -> i32;
type Tell = unsafe extern "system" fn(HANDLE, i32, *const u32, u32) -> i32;
const DISK: i32 = 33; // ProcessIoPriority. There is no other way to say this for all threads and files at once.

fn of_disk() -> Option<(Ask, Tell)> {
    static FUNCTIONS: OnceLock<Option<(Ask, Tell)>> = OnceLock::new();
    *FUNCTIONS.get_or_init(|| unsafe {
        let library = GetModuleHandleW(w!("ntdll.dll"));
        let ask = GetProcAddress(library, s!("NtQueryInformationProcess"))?;
        let tell = GetProcAddress(library, s!("NtSetInformationProcess"))?;
        Some((
            transmute::<unsafe extern "system" fn() -> isize, Ask>(ask),
            transmute::<unsafe extern "system" fn() -> isize, Tell>(tell),
        ))
    })
}
impl Urgency {
    const LEAST: Self = Self { processor: IDLE_PRIORITY_CLASS, disk: 0, memory: MEMORY_PRIORITY_LOW };

    fn of(processor: Rank, disk: Rank) -> Self {
        Self {
            processor: match processor {
                Rank::Lowest => IDLE_PRIORITY_CLASS,
                Rank::Low => BELOW_NORMAL_PRIORITY_CLASS,
                Rank::Normal => NORMAL_PRIORITY_CLASS,
            },
            disk: match disk {
                Rank::Lowest => 0,
                Rank::Low => 1,
                Rank::Normal => 2,
            },
            // what has been read must not push out what others have there, unless somebody wants the disk to hurry
            memory: if disk == Rank::Normal { MEMORY_PRIORITY_NORMAL } else { MEMORY_PRIORITY_LOW },
        }
    }
    fn now() -> Self {
        unsafe {
            let me = GetCurrentProcess();
            let (mut disk, mut memory) = (2, MEMORY_PRIORITY_INFORMATION { MemoryPriority: MEMORY_PRIORITY_NORMAL });
            if let Some((ask, _)) = of_disk() {
                ask(me, DISK, &mut disk, 4, core::ptr::null_mut());
            }
            let size = size_of::<MEMORY_PRIORITY_INFORMATION>() as u32;
            GetProcessInformation(me, ProcessMemoryPriority, (&raw mut memory).cast::<c_void>(), size);
            Self { processor: GetPriorityClass(me), disk, memory: memory.MemoryPriority }
        }
    }
    /// If something of it is not allowed, the rest still helps.
    fn set(self) {
        unsafe {
            let me = GetCurrentProcess();
            SetPriorityClass(me, self.processor);
            if let Some((_, tell)) = of_disk() {
                tell(me, DISK, &self.disk, 4);
            }
            let memory = MEMORY_PRIORITY_INFORMATION { MemoryPriority: self.memory };
            let size = size_of::<MEMORY_PRIORITY_INFORMATION>() as u32;
            SetProcessInformation(me, ProcessMemoryPriority, (&raw const memory).cast::<c_void>(), size);
        }
    }
}

/// Whether this process, with everything that goes on in it, takes the processor and the disk only while nobody else wants them. Then it is as it was before. If nobody else wants anything, it
/// is as quick as ever, but for files that have to come from an SSD: Windows takes up to half as long again for these.
///
/// Windows has a mode of its own for that, `PROCESS_MODE_BACKGROUND_BEGIN`. But it leaves a process no more than 32 MB of memory at a time: to go through a gigabyte takes eight times as long.
pub fn run_in_background(on: bool) {
    static BEFORE: Mutex<Option<Urgency>> = Mutex::new(None);
    let mut before = lock(&BEFORE);
    if on && before.is_none() {
        *before = Some(Urgency::now());
        Urgency::LEAST.set();
    } else if !on && let Some(before) = before.take() {
        before.set();
    }
}

/// How much this process stands in the way of others from now on, for the processor and for the disk. For a process that is there for one job.
pub fn set_priority(processor: Rank, disk: Rank) {
    Urgency::of(processor, disk).set();
}

/// Whether the PC stays awake although nobody touches it. The screen may go dark all the same. It counts as long as the calling thread lives, or until that takes it back.
pub fn stay_awake(on: bool) {
    unsafe { SetThreadExecutionState(ES_CONTINUOUS | if on { ES_SYSTEM_REQUIRED } else { 0 }) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sleep() {
        // it tells what was before
        let state = |new| unsafe { SetThreadExecutionState(ES_CONTINUOUS | new) };
        stay_awake(true);
        assert_eq!(state(0), ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        stay_awake(true);
        stay_awake(false);
        assert_eq!(state(0), ES_CONTINUOUS);
    }

    /// What the process has of its memory without asking for it again.
    fn working_set() -> usize {
        type Ask = unsafe extern "system" fn(HANDLE, *mut [usize; 9], u32) -> i32;
        unsafe {
            let ask = GetProcAddress(GetModuleHandleW(w!("kernel32.dll")), s!("K32GetProcessMemoryInfo")).unwrap();
            let ask = transmute::<unsafe extern "system" fn() -> isize, Ask>(ask);
            let mut counters = [0; 9]; // PROCESS_MEMORY_COUNTERS
            assert!(ask(GetCurrentProcess(), &mut counters, size_of_val(&counters) as u32) != 0);
            counters[2]
        }
    }
    /// It counts for threads that are there already as well.
    #[test]
    fn in_the_background_and_back() {
        use std::sync::mpsc::channel;
        // whoever has started this may have the least itself, and that comes along
        let given = Urgency::now();
        let before = Urgency { processor: NORMAL_PRIORITY_CLASS, disk: 2, memory: MEMORY_PRIORITY_NORMAL };
        before.set();
        assert_eq!(Urgency::now(), before);
        let (wake, wait) = channel();
        let (tell, hear) = channel();
        // what counts when this thread reads something
        let of_thread = move || unsafe {
            type Ask = unsafe extern "system" fn(HANDLE, i32, *mut u32, u32, *mut u32) -> i32;
            let ask = GetProcAddress(GetModuleHandleW(w!("ntdll.dll")), s!("NtQueryInformationThread")).unwrap();
            let ask = transmute::<unsafe extern "system" fn() -> isize, Ask>(ask);
            let mut disk = 77;
            assert!(ask(GetCurrentThread(), 22, &mut disk, 4, core::ptr::null_mut()) >= 0); // ThreadIoPriority
            disk
        };
        let thread = std::thread::spawn(move || wait.iter().for_each(|()| tell.send(of_thread()).unwrap()));
        let disk = || {
            wake.send(()).unwrap();
            hear.recv().unwrap()
        };
        let usual = disk();
        for _ in 0..2 {
            run_in_background(true);
            run_in_background(true);
            assert_eq!((Urgency::now(), disk()), (Urgency::LEAST, 0));
            // Windows' own mode would only leave 32 MB of this
            let mut much = vec![1u8; 100 << 20];
            much.iter_mut().step_by(4096).for_each(|x| *x += 1);
            assert!(working_set() > 90 << 20, "{} bytes", working_set());
            run_in_background(false);
            run_in_background(false);
            assert_eq!((Urgency::now(), disk()), (before, usual));
        }
        // each of the two by itself
        assert_eq!(Urgency::of(Rank::Lowest, Rank::Lowest), Urgency::LEAST);
        for processor in [Rank::Lowest, Rank::Low, Rank::Normal] {
            for (want, rank) in [Rank::Lowest, Rank::Low, Rank::Normal].into_iter().enumerate() {
                set_priority(processor, rank);
                assert_eq!((Urgency::now(), disk()), (Urgency::of(processor, rank), want as u32));
            }
        }
        assert_eq!(Urgency::now(), before);
        given.set();
        drop(wake);
        thread.join().unwrap();
    }
}
