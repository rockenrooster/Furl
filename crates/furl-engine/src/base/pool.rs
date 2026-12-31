//! A small thread pool with priorities and a blocking parallel loop.
use core::any::Any;
use core::cell::Cell;
use core::cmp::Ordering as Order;
use core::mem::{MaybeUninit, forget};
use core::ptr::null;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;

use super::disk::{DiskFailed, with_disk};
use super::heap::Roomy;
use super::memory::{self, NoMemory};
use super::{Apart, Fault, Res, Sent, heap, per_thread, system, topology};
use crate::api::Signal;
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
    Fault::from(Error { code: Errc::Io, detail: format!("{}: {what}", crate::INTERNAL_ERROR), ..Default::default() })
}

/// Calls f() and turns all that can go wrong in it into a `Fault`: no memory, a disk that fails while a file is
/// read or written as memory, and mistakes in this program.
pub fn attempt<R>(f: impl FnOnce() -> Res<R>) -> Res<R> {
    #[cfg(feature = "testing")]
    let _inside = heap::testing::inside();
    if !system::can_unwind() {
        return Err(Fault::NoMemory);
    }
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
thread_local!(static STOP: Cell<*const Signal> = const { Cell::new(null()) });
/// What a task ends with that nobody needs any more.
struct Stopped;
/// Until the end of the innermost `attempt()`. The token has to live that long.
pub fn works_for(stop: &StopToken) {
    STOP.set(stop.signal());
}
/// Whether the job of this thread has been cancelled. Waits while it is paused.
#[inline(always)]
pub fn cancelled() -> bool {
    let stop = STOP.get();
    !stop.is_null() && unsafe { (*stop).stopped() }
}
/// Leaves the task if that is so, or if memory has run out.
#[inline(always)]
pub fn cancel_point() {
    if cancelled() {
        resume_unwind(Box::new(Stopped));
    }
    heap::check();
}

/// A mutex cannot be left in a bad state here: what is done under a lock does not fail.
pub fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
pub fn wait<'a, T>(c: &Condvar, g: MutexGuard<'a, T>) -> MutexGuard<'a, T> {
    c.wait(g).unwrap_or_else(|e| e.into_inner())
}

/// Things to be done of which threads wait for the last one.
pub struct Countdown(AtomicU32);
impl Countdown {
    pub fn new(n: usize) -> Self {
        Self(AtomicU32::new(u32::try_from(n).expect("nobody has so many things to do")))
    }
    pub fn done(&self, n: usize) {
        let place = &raw const self.0;
        if self.0.fetch_sub(n as u32, Ordering::AcqRel) == n as u32 {
            // whoever waits may be gone after that, and the address with it, which does no harm to this call
            system::wake_all(place);
        }
    }
    pub fn wait(&self) {
        loop {
            let left = self.0.load(Ordering::Acquire);
            if left == 0 {
                return;
            }
            system::sleep_on(&self.0, left);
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
    /// Threads that wait for a task.
    idle: usize,
    /// How many of them have to stay free for what is urgent, and who wants that.
    kept: usize,
    keepers: usize,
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
            let least =
                if queues.keepers != 0 && queues.idle < queues.kept { Priority::Urgent } else { Priority::Background };
            let Some(task) = queues.tasks[least as usize..].iter_mut().rev().find_map(VecDeque::pop_front) else {
                if queues.stopping {
                    break;
                }
                queues.idle += 1;
                queues = wait(&self.wake, queues);
                queues.idle -= 1;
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

/// As long as this lives, an eighth of the threads does nothing but urgent tasks.
pub struct SomeFree<'a>(&'a Inner);
impl Drop for SomeFree<'_> {
    fn drop(&mut self) {
        lock(&self.0.queues).keepers -= 1;
        self.0.wake.notify_all();
    }
}

pub struct Pool {
    inner: Arc<Inner>,
    workers: Vec<JoinHandle<()>>,
    /// See `give_up()`.
    useless: OnceLock<Fault>,
}
impl Pool {
    pub fn new(threads: u32) -> Res<Self> {
        heap::lay_in()?;
        let mut pool = Self { inner: Arc::default(), workers: Vec::new(), useless: OnceLock::new() };
        for _ in 0..threads.max(1) {
            let inner = pool.inner.clone();
            let worker = std::thread::Builder::new().name("furl".into()).spawn(move || inner.work());
            // that is what comes when there is no memory for a thread
            pool.workers.push(worker.map_err(|_| Fault::NoMemory)?);
        }
        lock(&pool.inner.queues).kept = pool.size() / 8;
        Ok(pool)
    }
    /// For short steps that wait for each other while there are many long tasks: if these took all threads, every step would have to wait until one of them has
    /// come to its end.
    pub fn keep_some_free(&self) -> SomeFree<'_> {
        lock(&self.inner.queues).keepers += 1;
        SomeFree(&self.inner)
    }
    pub fn size(&self) -> usize {
        self.workers.len()
    }
    /// Nothing that is still to be done here is of any use, because of that: the archive cannot be written any more, for example. Long tasks hear it as soon as they ask whether to go on, see `Job::check`.
    pub fn give_up(&self, why: &Fault) {
        let _ = self.useless.set(why.clone());
    }
    /// The reason if somebody has given up.
    pub fn check(&self) -> Res {
        self.useless.get().map_or(Ok(()), |why| Err(why.clone()))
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
    /// The same, but the caller does something else first. These calls are in the queue before that begins.
    pub fn each_while(
        &self, n: usize, priority: Priority, body: impl Fn(usize) -> Res + Sync, meanwhile: impl FnOnce() -> Res,
    ) -> Res {
        let shared = Loop::new(n, &body);
        self.submit_all(priority, n.min(self.size()), || Task::Loop(shared.clone()));
        let other = attempt(meanwhile);
        if self.on_worker() {
            shared.run();
        }
        shared.finish().and(other)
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
                unsafe { memory::release(&piece) }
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

// ---- long lists

/// With fewer things than that one thread is through before others have begun.
const MANY: usize = 20_000;

/// Threads for a single step outside of a job, such as making the list of a million files. None if there are too few things for that, and also if there is no memory for threads: then whoever asks does it alone.
pub fn for_many(things: usize) -> Option<Pool> {
    if things >= MANY { for_tasks(16) } else { None }
}
/// The same for a few tasks that take long enough each, and no more threads than that.
pub fn for_tasks(n: usize) -> Option<Pool> {
    let threads = topology::processor_count().min(n.min(16) as u32);
    if threads > 1 { Pool::new(threads).ok() } else { None }
}
/// A list of what `make` says for every number below n, by the threads of the pool, if there is one.
pub fn list_of<T: Send>(pool: Option<&Pool>, n: usize, make: impl Fn(usize) -> T + Sync) -> Res<Vec<T>> {
    /// If something goes wrong, what is there already has to go as well.
    struct Part<'a, T>(&'a mut [MaybeUninit<T>], usize);
    impl<T> Drop for Part<'_, T> {
        fn drop(&mut self) {
            self.0[..self.1].iter_mut().for_each(|x| unsafe { x.assume_init_drop() });
        }
    }
    let mut all = heap::list(n);
    let Some(pool) = pool else {
        (0..n).for_each(|i| all.push(make(i)));
        return Ok(all);
    };
    let size = n.div_ceil(4 * pool.size()).max(1);
    let mut parts = heap::gather(all.spare_capacity_mut()[..n].chunks_mut(size).map(|room| Part(room, 0)));
    pool.each_of(&mut parts, Priority::Urgent, |k, Part(room, made)| {
        for (i, x) in room.iter_mut().enumerate() {
            x.write(make(k * size + i));
            *made += 1;
        }
        Ok(())
    })?;
    parts.into_iter().for_each(forget);
    unsafe { all.set_len(n) };
    Ok(all)
}
/// `sort_unstable_by()`, by the threads of the pool, if there is one. `order` must not call two of them equal, or where they come depends on the number of threads.
pub fn sort_by<T: Copy + Send + Sync>(
    pool: Option<&Pool>, all: &mut [T], order: impl Fn(&T, &T) -> Order + Sync,
) -> Res {
    let Some(pool) = pool.filter(|_| all.len() >= 1000) else {
        all.sort_unstable_by(order);
        return Ok(());
    };
    // A few of them, put in order, are the borders between lists that have nothing to do with each other any more.
    let n = pool.size();
    let mut some = heap::gather(all.iter().step_by((all.len() / (32 * n)).max(1)).copied());
    some.sort_unstable_by(&order);
    let borders = heap::gather((1..n).map(|i| some[i * some.len() / n]));
    let size = all.len().div_ceil(n);
    let mut parts: Vec<Vec<Vec<T>>> = heap::gather(all.chunks(size).map(|_| Vec::new()));
    pool.each_of(&mut parts, Priority::Urgent, |k, lists| {
        *lists = heap::gather((0..n).map(|_| heap::list(size / n)));
        for x in all.chunks(size).nth(k).unwrap() {
            lists[borders.partition_point(|b| order(b, x).is_lt())].add(*x);
        }
        Ok(())
    })?;
    let (mut places, mut rest) = (heap::list(n), all);
    for i in 0..n {
        places.push(rest.split_off_mut(..parts.iter().map(|lists| lists[i].len()).sum()).unwrap());
    }
    pool.each_of(&mut places, Priority::Urgent, |i, place| {
        let mut to = &mut place[..];
        for lists in &parts {
            to.split_off_mut(..lists[i].len()).unwrap().copy_from_slice(&lists[i]);
        }
        place.sort_unstable_by(&order);
        Ok(())
    })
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

    /// The caller is not kept waiting, all calls are done in the end, and whatever goes wrong comes back, from here and from there.
    #[test]
    fn something_else_meanwhile() {
        let pool = Pool::new(3).unwrap();
        for inside in [false, true] {
            let (count, seen) = (AtomicUsize::new(0), AtomicUsize::new(0));
            let one = |_| {
                count.fetch_add(1, Ordering::Relaxed);
                Ok(())
            };
            let all = |_| {
                pool.each_while(100, Priority::Normal, one, || {
                    seen.fetch_add(1, Ordering::Relaxed);
                    pool.each(10, Priority::Urgent, one)
                })
            };
            if inside {
                pool.each(5, Priority::Normal, all).unwrap()
            } else {
                all(0).unwrap()
            }
            let times = if inside { 5 } else { 1 };
            assert_eq!((count.into_inner(), seen.into_inner()), (110 * times, times));
        }
        let fails = |_| Err(Fault::Damaged);
        assert!(matches!(pool.each_while(9, Priority::High, fails, || Ok(())), Err(Fault::Damaged)));
        assert!(matches!(pool.each_while(9, Priority::High, |_| Ok(()), || Err(Fault::Damaged)), Err(Fault::Damaged)));
        assert!(matches!(pool.each_while(0, Priority::High, fails, || memory::no_memory()), Err(Fault::NoMemory)));
        assert!(pool.each_while(0, Priority::High, fails, || Ok(())).is_ok());
    }

    /// Long tasks leave some threads to what is urgent, as long as somebody wants that, and get them all afterwards.
    #[test]
    fn some_stay_free() {
        const THREADS: usize = 16;
        let pool = Pool::new(THREADS as u32).unwrap();
        let (at_once, most, go) =
            (AtomicUsize::new(0), AtomicUsize::new(0), core::sync::atomic::AtomicBool::new(false));
        let long = |_| {
            most.fetch_max(at_once.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            while !go.load(Ordering::SeqCst) {
                std::thread::yield_now();
            }
            at_once.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        };
        let begun = |n: usize| {
            let since = std::time::Instant::now();
            while at_once.load(Ordering::SeqCst) < n {
                assert!(since.elapsed().as_secs() < 60, "only {} of {n} have begun", at_once.load(Ordering::SeqCst));
                std::thread::yield_now();
            }
        };
        for keepers in 0..3 {
            most.store(0, Ordering::SeqCst);
            go.store(false, Ordering::SeqCst);
            let mut free: Vec<SomeFree> = (0..keepers).map(|_| pool.keep_some_free()).collect();
            let some = THREADS - THREADS / 8;
            pool.each_while(3 * THREADS, Priority::High, long, || {
                if keepers != 0 {
                    begun(some);
                    // this would never come to its end if long tasks had taken all threads
                    pool.each(40, Priority::Urgent, |_| Ok(()))?;
                    assert_eq!(most.load(Ordering::SeqCst), some, "{keepers} keepers");
                    free.clear();
                }
                begun(THREADS);
                go.store(true, Ordering::SeqCst);
                Ok(())
            })
            .unwrap();
        }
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
    /// Lists made and sorted by several threads are the same as those of one, whatever is in them.
    #[test]
    fn long_lists() {
        let mut x = 1u64;
        let mut number = || {
            x = x.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            x >> 33
        };
        for threads in [1, 3, 8] {
            let pool = Pool::new(threads).unwrap();
            for n in [0, 1, 999, 1000, 1001, 30_000] {
                let words = list_of(Some(&pool), n, |i| format!("{i}")).unwrap();
                assert!(words.len() == n && words.iter().enumerate().all(|(i, x)| *x == format!("{i}")));
                assert_eq!(words, list_of(None, n, |i| format!("{i}")).unwrap());
                let random: Vec<u64> = (0..n).map(|_| number()).collect();
                let (up, down): (Vec<u64>, Vec<u64>) = (0..n as u64).map(|i| (i, n as u64 - i)).unzip();
                let few: Vec<u64> = random.iter().map(|x| x % 3).collect();
                let all_but_one: Vec<u64> = (0..n).map(|i| u64::from(i == n / 2)).collect();
                for keys in [random, up, down, few, all_but_one] {
                    // the second number tells equals apart
                    let mut all: Vec<(u64, usize)> = keys.into_iter().zip(0..).collect();
                    let mut other = all.clone();
                    sort_by(Some(&pool), &mut all, |a, b| a.cmp(b)).unwrap();
                    other.sort_unstable();
                    assert!(all == other, "{n} with {threads} threads");
                }
            }
        }
    }
    /// Whoever asks hears the first reason to give up.
    #[test]
    fn giving_up() {
        let pool = Pool::new(2).unwrap();
        assert!(pool.check().is_ok());
        pool.give_up(&Error::new(Errc::DiskFull, "first", "").into());
        pool.give_up(&Fault::NoMemory);
        let of_task = pool.each(5, Priority::Normal, |_| pool.check());
        for r in [pool.check(), of_task] {
            assert!(matches!(r, Err(Fault::Error(e)) if e.detail == "first"));
        }
    }
    /// If one of the threads cannot go on, nothing of what is there already stays behind.
    #[test]
    fn a_list_that_is_not_finished() {
        static THERE: AtomicU32 = AtomicU32::new(0);
        struct Thing;
        impl Drop for Thing {
            fn drop(&mut self) {
                THERE.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let make = |i: usize| {
            if i == 7000 {
                memory::no_memory();
            }
            THERE.fetch_add(1, Ordering::Relaxed);
            Thing
        };
        let pool = Pool::new(4).unwrap();
        assert!(matches!(list_of(Some(&pool), 10_000, make), Err(Fault::NoMemory)));
        assert_eq!(THERE.load(Ordering::Relaxed), 0);
        assert_eq!(list_of(Some(&pool), 5000, make).unwrap().len(), 5000);
        assert_eq!(THERE.load(Ordering::Relaxed), 0);
    }
}
