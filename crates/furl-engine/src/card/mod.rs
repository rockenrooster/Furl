//! The graphics card helps to undo block sorts. That is worth it from about a gigabyte of text on, packed at the highest level: blocks of
//! 16 MB are too large for the caches of a processor. A card follows their chains while the processor does everything else.
//!
//! Nobody relies on it. It is opened while the job goes on, every block that comes back is checked, and after the first mistake, without a
//! card, with too little memory or with a driver that fails, the processor does it all, as it does for smaller archives anyway.
#[cfg(windows)]
pub mod vulkan;

use core::cell::UnsafeCell;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::Builder;
use std::time::Duration;

use crate::base::memory;
use crate::base::pool::{attempt, lock, wait};
use crate::base::system::raise_priority;

/// What the unpacker needs of a card. There are some places for blocks, which are undone side by side.
pub trait Helper: Send + Sync {
    /// Makes another place. False if there cannot be any more.
    fn grow(&self) -> bool;
    /// Whether there is a free place, and one of them.
    fn has_room(&self) -> bool;
    fn take(&self) -> Option<usize>;
    /// Copies a sorted block there and begins with it. `starts` as for `bwt::inverse()`, and they must be plausible.
    fn begin(&self, place: usize, sorted: &[u8], starts: &[u32]) -> bool;
    /// Waits until the card is done with it. False if that failed: then nobody may use this place or any other one again.
    fn finish(&self, place: usize) -> bool;
    /// Only after `finish()`: the text, and the row where a chain has ended, counted from 0.
    fn text(&self, place: usize) -> &[u8];
    fn end(&self, place: usize, chain: usize) -> u32;
    fn give_back(&self, place: usize);
    /// It has made a mistake.
    fn fail(&self);
}

/// When the card is asked for help. Tests change that.
pub struct Limits {
    /// So many symbols, at least, in blocks of ...
    pub symbols: AtomicU64,
    /// ... at least that many.
    pub block: AtomicU64,
    /// More memory than this has to be left: what is made on the card counts as this program's as well, and the job itself needs some.
    pub memory: AtomicU64,
}
pub static LIMITS: Limits =
    Limits { symbols: AtomicU64::new(700 << 20), block: AtomicU64::new(4 << 20), memory: AtomicU64::new(4 << 30) };

pub type Open = fn() -> Option<Box<dyn Helper>>;
/// An `Open`. If nobody ever writes that, the compiler sees that `is_allowed()` is false, and leaves everything behind it out of the program.
static OPEN: AtomicPtr<()> = AtomicPtr::new(null_mut());
static PROGRAM: Mutex<Program> = Mutex::new(Program::EndsSoon);
/// A card that has failed once is left alone.
static FAILED: AtomicBool = AtomicBool::new(false);

/// What kind of program wants help.
#[derive(Clone)]
pub enum Program {
    /// It does a single job. When it ends, the system gives everything back, in less time.
    EndsSoon,
    /// Everything has to be given back after each job. A driver that crashes takes the whole program with it, and would do so again whenever
    /// somebody tries. So a note lies here as long as the card is in use, and whoever finds one does without the card for a month.
    GoesOn { note: Option<PathBuf> },
}
/// The one that this PC has indeed. So far only Windows is asked for it.
pub fn real() -> Option<Open> {
    #[cfg(windows)]
    return Some(vulkan::open);
    #[cfg(not(windows))]
    None
}
/// To be called by programs that want this. `Furl.sfx` does not, because it should be small.
pub fn allow(program: Program) {
    pretend(real(), program);
}
/// The same with another card, for tests, or without any.
pub fn pretend(open: Option<Open>, program: Program) {
    *lock(&PROGRAM) = program;
    OPEN.store(open.map_or(null_mut(), |open| open as *mut ()), Ordering::Release);
}
#[inline(always)]
pub fn is_allowed() -> bool {
    !OPEN.load(Ordering::Acquire).is_null()
}
/// Whether it has failed, and forgets that. For tests.
pub fn has_failed() -> bool {
    FAILED.swap(false, Ordering::Relaxed)
}

struct Note(PathBuf);
impl Note {
    const VALID: Duration = Duration::from_secs(30 * 24 * 3600);
    /// None if there is one already. Another version of Furl may have better luck.
    fn leave(file: PathBuf) -> Option<Self> {
        let who = format!("Furl {} ", crate::VERSION);
        let age = || fs::metadata(&file).ok()?.modified().ok()?.elapsed().ok();
        if fs::read(&file).is_ok_and(|text| text.starts_with(who.as_bytes())) && age().is_none_or(|x| x < Self::VALID) {
            return None;
        }
        let text = "is using the graphics card. If it is not even running, a driver has crashed, and it does without the card for a month.\n";
        // without a place for notes it has to go without
        _ = file.parent().map(fs::create_dir_all);
        _ = fs::write(&file, who + text);
        Some(Self(file))
    }
}
impl Drop for Note {
    fn drop(&mut self) {
        _ = fs::remove_file(&self.0);
    }
}

/// Closed by the thread that has opened it.
#[derive(Default)]
struct Opened(UnsafeCell<OnceLock<Box<dyn Helper>>>);
unsafe impl Sync for Opened {}
impl Opened {
    fn get(&self) -> Option<&dyn Helper> {
        unsafe { &*self.0.get() }.get().map(|c| &**c)
    }
    fn set(&self, card: Box<dyn Helper>) {
        _ = unsafe { &*self.0.get() }.set(card);
    }
    /// # Safety
    /// Nobody has it any more.
    unsafe fn close(&self) {
        drop((*self.0.get()).take());
    }
}

/// The card for a single job: it holds memory that others may want.
pub struct Help(Arc<Shared>);
#[derive(Default)]
struct Shared {
    card: Opened,
    state: Mutex<State>,
    wake: Condvar,
}
#[derive(Default)]
struct State {
    job_is_over: bool,
    /// The thread has nothing more to do with the driver.
    done: bool,
}
impl Shared {
    /// The life of the thread that opens and closes the card.
    fn attend(self: &Arc<Self>, open: Open, program: Program) {
        let ends_soon = matches!(program, Program::EndsSoon);
        let _note = match program {
            Program::GoesOn { note: Some(file) } => match Note::leave(file) {
                None => return,
                note => note,
            },
            _ => None,
        };
        let plenty = || memory::left_to_ask_for() > LIMITS.memory.load(Ordering::Relaxed);
        if !plenty() {
            return;
        }
        match open() {
            Some(card) => self.card.set(card),
            None => return FAILED.store(true, Ordering::Relaxed),
        }
        while plenty() && !lock(&self.state).job_is_over && self.card.get().is_some_and(|c| c.grow()) {}
        if ends_soon {
            return core::mem::forget(self.clone()); // to close it would take a tenth of a second
        }
        let mut state = lock(&self.state);
        while !state.job_is_over {
            state = wait(&self.wake, state);
        }
        drop(state);
        // the job was the only one to have it
        unsafe { self.card.close() };
    }
}
impl Help {
    /// `symbols`: how many there are in large blocks. The card is not there yet when this returns.
    pub fn ask(symbols: u64) -> Option<Self> {
        if !is_allowed() || symbols < LIMITS.symbols.load(Ordering::Relaxed) || FAILED.load(Ordering::Relaxed) {
            return None;
        }
        let open = unsafe { core::mem::transmute::<*mut (), Open>(OPEN.load(Ordering::Acquire)) };
        let (program, shared) = (lock(&PROGRAM).clone(), Arc::new(Shared::default()));
        let its = shared.clone();
        let work = move || {
            // all processors are busy, and the sooner the card is there, the better
            raise_priority();
            _ = attempt(|| {
                its.attend(open, program);
                Ok(())
            });
            lock(&its.state).done = true;
            its.wake.notify_all();
        };
        Builder::new().name("furl card".into()).spawn(work).ok()?;
        Some(Self(shared))
    }
    /// As soon as it is there, and as long as nothing has gone wrong.
    pub fn card(&self) -> Option<&dyn Helper> {
        self.opened().filter(|_| !FAILED.load(Ordering::Relaxed))
    }
    /// The same for what it has begun with, also when something has gone wrong since.
    pub fn opened(&self) -> Option<&dyn Helper> {
        self.0.card.get()
    }
    pub fn failed(&self) {
        FAILED.store(true, Ordering::Relaxed);
        if let Some(card) = self.opened() {
            card.fail();
        }
    }
}
impl Drop for Help {
    fn drop(&mut self) {
        let mut state = lock(&self.0.state);
        state.job_is_over = true;
        self.0.wake.notify_all();
        // The program may end after this, but had better not in the middle of what a driver does. Unless that hangs.
        let waited = self.0.wake.wait_timeout_while(state, PATIENCE, |state| !state.done);
        if waited.is_ok_and(|(_, waited)| waited.timed_out()) {
            FAILED.store(true, Ordering::Relaxed);
        }
    }
}
/// For what a driver does before and after a job.
const PATIENCE: Duration = Duration::from_secs(5);
