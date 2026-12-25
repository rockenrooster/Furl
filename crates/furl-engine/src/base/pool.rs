//! A small thread pool with priorities and a blocking parallel loop.
use core::any::Any;
use core::cell::Cell;
use core::ffi::c_void;
use core::ptr::null;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::JoinHandle;

use windows_sys::Win32::System::Threading::{
    GetCurrentThread, INFINITE, SetThreadPriority, THREAD_PRIORITY_HIGHEST, WaitOnAddress, WakeByAddressAll,
};

use super::disk::{DiskFailed, with_disk};
use super::memory::{self, NoMemory};
use super::{Apart, Fault, Res, Sent, heap, per_thread};
use crate::{Errc, Error, StopToken};

/// Higher runs first. Long tasks get high priorities so that they do not end up alone at the end of a job.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Priority {
    Background,
    Normal,
    High,
    Urgent,
}

/// What the value that a panic carries says about it.
fn fault_of(why: Box<dyn Any + Send>) -> Fault {
    if why.is::<NoMemory>() {
        return Fault::NoMemory;
    }
    if why.is::<Stopped>() {
        return Fault::Cancelled;
    }
    let what = why.downcast_ref::<&str>().map(|s| s.to_string());
    let what = what.or_else(|| why.downcast_ref::<String>().cloned()).unwrap_or_default();
    Fault::from(Error { code: Errc::Io, detail: format!("Furl has made a mistake: {what}"), ..Default::default() })
}

/// Calls f() and turns all that can go wrong in it into a `Fault`: no memory, a disk that fails while a file is
/// read or written as memory, and mistakes in this program.
pub fn attempt<R>(f: impl FnOnce() -> Res<R>) -> Res<R> {
    #[cfg(feature = "testing")]
    let _inside = heap::testing::inside();
    let before = STOP.get();
    let r = catch_unwind(AssertUnwindSafe(|| with_disk(f)));
    STOP.set(before);
    match r {
        Ok(Ok(r)) => r,
        Ok(Err(DiskFailed)) => Err(Fault::DiskFailed),
        Err(why) => Err(fault_of(why)),
    }
}

// Codecs know nothing about jobs, but some of their loops take a second. So every thread remembers whom it works for.
thread_local!(static STOP: Cell<*const AtomicBool> = const { Cell::new(null()) });
/// What a task ends with that nobody needs any more.
struct Stopped;
/// Until the end of the innermost `attempt()`. The token has to live that long.
pub fn works_for(stop: &StopToken) {
    STOP.set(stop.flag());
}
/// Whether the job of this thread has been cancelled.
#[inline(always)]
pub fn cancelled() -> bool {
    let stop = STOP.get();
    !stop.is_null() && unsafe { (*stop).load(Ordering::Relaxed) }
}
/// Leaves the task if that is so, or if memory has run out.
#[inline(always)]
pub fn cancel_point() {
    if cancelled() {
        resume_unwind(Box::new(Stopped));
    }
    heap::check();
}

/// For a thread that has hardly anything to do itself, but others wait for it: all processors are busy, and without this it might only get
/// its turn when somebody else's is over.
pub fn raise_priority() {
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST) };
}

/// A mutex cannot be left in a bad state here: what is done under a lock does not fail.
pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    c.wait(g).unwrap_or_else(|e| e.into_inner())
}

/// Things to be done of which threads wait for the last one.
pub struct Countdown(AtomicUsize);
impl Countdown {
    pub const fn new(n: usize) -> Self {
        Self(AtomicUsize::new(n))
    }
    pub fn done(&self, n: usize) {
        if self.0.fetch_sub(n, Ordering::AcqRel) == n {
            // whoever waits may be gone after that, and the address with it, which does no harm to this call
            unsafe { WakeByAddressAll(self.0.as_ptr().cast::<c_void>()) };
        }
    }
    pub fn wait(&self) {
        loop {
            let left = self.0.load(Ordering::Acquire);
            if left == 0 {
                return;
            }
            unsafe {
                WaitOnAddress(self.0.as_ptr().cast::<c_void>(), (&raw const left).cast(), size_of::<usize>(), INFINITE)
            };
        }
    }
}

/// The first of the faults that several threads meet.
#[derive(Default)]
pub struct First(Mutex<Option<Fault>>);
impl First {
    pub const fn new() -> Self {
        Self(Mutex::new(None))
    }
    pub fn note(&self, r: Res) {
        if let Err(e) = r {
            Fault::keep(&mut lock(&self.0), e);
        }
    }
    pub fn is_some(&self) -> bool {
        lock(&self.0).is_some()
    }
    pub fn result(&self) -> Res {
        lock(&self.0).take().map_or(Ok(()), Err)
    }
}

struct Loop {
    /// Lives until `left` has come down to 0; is not touched any more by whoever finds nothing left to begin.
    body: Sent<*const (dyn Fn(usize) -> Res + Sync)>,
    n: usize,
    next: AtomicUsize,
    left: Countdown,
    error: First,
}
impl Loop {
    fn new(n: usize, body: &(dyn Fn(usize) -> Res + Sync)) -> Arc<Self> {
        // the lifetime goes; `finish` comes before its end
        let body: *const (dyn Fn(usize) -> Res + Sync) = unsafe { core::mem::transmute(body) };
        Arc::new(Self { body: Sent(body), n, next: AtomicUsize::new(0), left: Countdown::new(n), error: First::new() })
    }
    fn begin_one(&self) -> bool {
        let i = self.next.fetch_add(1, Ordering::Relaxed);
        if i < self.n {
            self.error.note(attempt(|| {
                heap::check();
                unsafe { (*self.body.get())(i) }
            }));
        }
        i < self.n
    }
    fn run(&self) {
        let mut done = 0;
        while self.begin_one() {
            done += 1;
        }
        if done != 0 {
            self.left.done(done);
        }
    }
    fn finish(&self) -> Res {
        self.left.wait();
        self.error.result()
    }
}

enum Task {
    Once(Box<dyn FnOnce() + Send>),
    /// As many turns of a loop as there are.
    Loop(Arc<Loop>),
    /// A single one.
    Turn(Arc<Loop>),
}

#[derive(Default)]
struct Queues {
    tasks: [VecDeque<Task>; 4],
    stopping: bool,
}
#[derive(Default)]
struct Inner {
    queues: Mutex<Queues>,
    wake: Condvar,
}
thread_local!(static POOL: Cell<*const Inner> = const { Cell::new(null()) });

impl Inner {
    fn work(self: Arc<Self>) {
        POOL.set(Arc::as_ptr(&self));
        let mut queues = lock(&self.queues);
        loop {
            let Some(task) = queues.tasks.iter_mut().rev().find_map(VecDeque::pop_front) else {
                if queues.stopping {
                    break;
                }
                queues = wait(&self.wake, queues);
                continue;
            };
            drop(queues);
            match task {
                Task::Once(f) => {
                    let _ = catch_unwind(AssertUnwindSafe(f));
                }
                Task::Loop(x) => x.run(),
                Task::Turn(x) => {
                    if x.begin_one() {
                        x.left.done(1);
                    }
                }
            }
            queues = lock(&self.queues);
        }
        drop(queues);
        memory::leave();
        per_thread::empty_all();
    }
}

pub struct Pool {
    inner: Arc<Inner>,
    workers: Vec<JoinHandle<()>>,
}
impl Pool {
    pub fn new(threads: u32) -> Res<Self> {
        heap::lay_in()?;
        let mut pool = Self { inner: Arc::default(), workers: Vec::new() };
        for _ in 0..threads.max(1) {
            let inner = pool.inner.clone();
            let worker = std::thread::Builder::new().name("furl".into()).spawn(move || inner.work());
            // that is what comes when there is no memory for a thread
            pool.workers.push(worker.map_err(|_| Fault::NoMemory)?);
        }
        Ok(pool)
    }
    pub fn size(&self) -> usize {
        self.workers.len()
    }
    fn on_worker(&self) -> bool {
        POOL.get() == Arc::as_ptr(&self.inner)
    }

    pub fn submit(&self, priority: Priority, task: impl FnOnce() + Send + 'static) {
        lock(&self.inner.queues).tasks[priority as usize].push_back(Task::Once(Box::new(task)));
        self.inner.wake.notify_one();
    }
    fn submit_all(&self, priority: Priority, count: usize, task: impl Fn() -> Task) {
        lock(&self.inner.queues).tasks[priority as usize].extend((0..count).map(|_| task()));
        for _ in 0..count {
            self.inner.wake.notify_one();
        }
    }

    /// Calls body(i) for i in 0..n on the pool's threads and, when called from one of them, on the caller as well.
    /// Returns when all calls are done, with the first fault.
    pub fn each(&self, n: usize, priority: Priority, body: impl Fn(usize) -> Res + Sync) -> Res {
        if n == 0 {
            return Ok(());
        }
        let inside = self.on_worker();
        if n == 1 && inside {
            return body(0);
        }
        let shared = Loop::new(n, &body);
        self.submit_all(priority, (n - usize::from(inside)).min(self.size()), || Task::Loop(shared.clone()));
        if inside {
            shared.run();
        }
        shared.finish()
    }
    /// The same for the elements of a slice.
    pub fn each_of<T: Send>(
        &self, all: &mut [T], priority: Priority, body: impl Fn(usize, &mut T) -> Res + Sync,
    ) -> Res {
        let apart = Apart::new(all);
        self.each(apart.len(), priority, |i| body(i, unsafe { apart.at(i) }))
    }
    /// The same for a few long tasks, one by one, so that more urgent work of others comes in between. Not for
    /// callers from the pool.
    pub fn each_apart(&self, n: usize, priority: Priority, body: impl Fn(usize) -> Res + Sync) -> Res {
        if n == 0 {
            return Ok(());
        }
        let shared = Loop::new(n, &body);
        self.submit_all(priority, n, || Task::Turn(shared.clone()));
        shared.finish()
    }

    /// Gives unused memory back to the system without waiting for it: the pool does it as soon as it has nothing
    /// better to do, at the latest before it ends.
    pub fn trim_memory(&self) {
        for piece in memory::drain() {
            self.submit(Priority::Background, move || {
                let piece = piece;
                unsafe { memory::release(piece.get()) }
            });
        }
    }
}
impl Drop for Pool {
    fn drop(&mut self) {
        lock(&self.inner.queues).stopping = true;
        self.inner.wake.notify_all();
        for w in self.workers.drain(..) {
            let _ = w.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::AtomicU32;

    use super::*;

    #[test]
    fn every_turn_comes_once() {
        let pool = Pool::new(5).unwrap();
        for n in [0, 1, 2, 7, 1000] {
            let seen: Vec<AtomicU32> = (0..n).map(|_| AtomicU32::new(0)).collect();
            let turn = |i: usize| {
                seen[i].fetch_add(1, Ordering::Relaxed);
                Ok(())
            };
            pool.each(n, Priority::Normal, turn).unwrap();
            pool.each_apart(n, Priority::High, turn).unwrap();
            assert!(seen.iter().all(|x| x.load(Ordering::Relaxed) == 2));
        }
        let mut squares = vec![0; 100];
        pool.each_of(&mut squares, Priority::Urgent, |i, x| {
            *x = i * i;
            Ok(())
        })
        .unwrap();
        assert!(squares.iter().enumerate().all(|(i, x)| *x == i * i));
    }

    #[test]
    fn loops_inside_of_loops() {
        let pool = Pool::new(3).unwrap();
        let sum = AtomicUsize::new(0);
        pool.each(20, Priority::Normal, |i| {
            pool.each(20, Priority::Urgent, |k| {
                sum.fetch_add(i * k, Ordering::Relaxed);
                Ok(())
            })
        })
        .unwrap();
        assert_eq!(sum.into_inner(), 190 * 190);
    }

    #[test]
    fn faults_come_back() {
        let pool = Pool::new(4).unwrap();
        let r = pool.each(50, Priority::Normal, |i| if i == 20 { Err(Fault::Damaged) } else { Ok(()) });
        assert!(matches!(r, Err(Fault::Damaged)));
        let r = pool.each(50, Priority::Normal, |i| if i == 20 { memory::no_memory() } else { Ok(()) });
        assert!(matches!(r, Err(Fault::NoMemory)));
        // the reason for all the others
        let r = pool.each(50, Priority::Normal, |i| if i == 49 { Err(Errc::Io.into()) } else { Err(Fault::Damaged) });
        assert!(matches!(r, Err(Fault::Error(e)) if e.code == Errc::Io));
        assert!(pool.each(50, Priority::Normal, |_| Ok(())).is_ok());
    }
}
