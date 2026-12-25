//! The order of work for a job whose tasks lead to further tasks. No thread waits as long as there is anything to
//! do, and there are no phases that would end with everybody waiting for the last one.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::pool::{Pool, Priority, attempt, lock, wait};
use super::topology::{StayNear, cache_groups, cache_here};
use super::{Fault, Res, Sent, heap};

/// Something that keeps a good part of a cache busy, and that several threads near it can do together.
pub trait Team<'a>: Send + Sync {
    /// Bytes that it goes through at random.
    fn memory(&self) -> usize;
    /// One thread, before all others.
    fn begin(&self) -> Res;
    /// Any number of threads, each at any time; returns when there is nothing left to begin.
    fn work(&self) -> Res;
    /// One thread, when all have returned. It may add what comes next.
    fn end(&self, agenda: &Agenda<'a>) -> Res;
    /// Whether somebody who is not in the pool could do all that instead ...
    fn may_go(&self) -> bool {
        false
    }
    /// ... and does it. If that comes to nothing after all, it has to be added once more.
    fn go(&self, _agenda: &Agenda<'a>) -> Res {
        Ok(())
    }
}
type Short<'a> = Box<dyn FnOnce(&Agenda<'a>) -> Res + Send + 'a>;

struct Running<'a> {
    id: usize,
    team: Arc<dyn Team<'a> + 'a>,
    memory: usize,
    inside: u32,
    open: bool, // ready for others, and there is something left to begin
}
#[derive(Default)]
struct Cache<'a> {
    teams: Vec<Running<'a>>,
    taken: usize, // bytes
    room: usize,
}
struct State<'a> {
    body: Option<Sent<*const (dyn Fn(usize) -> Res + Sync)>>,
    next: usize,
    count: usize,
    teams: VecDeque<Arc<dyn Team<'a> + 'a>>,
    begun: usize, // so many teams, which gives each a number
    short: VecDeque<Short<'a>>,
    caches: Vec<Cache<'a>>,
    busy: usize,    // threads that are doing something and may add to the agenda
    waiting: usize, // threads that have found nothing to do
    error: Option<Fault>,
}

/// 'a: how long the things live that its tasks use.
pub struct Agenda<'a> {
    pool: &'a Pool,
    state: Mutex<State<'a>>,
    wake: Condvar,
}
type Guard<'s, 'a> = MutexGuard<'s, State<'a>>;

impl<'a> Agenda<'a> {
    pub fn new(pool: &'a Pool) -> Self {
        let caches =
            cache_groups().iter().map(|g| Cache { teams: Vec::new(), taken: 0, room: g.bytes / 3 * 2 }).collect();
        let state = State {
            body: None,
            next: 0,
            count: 0,
            teams: VecDeque::new(),
            begun: 0,
            short: VecDeque::new(),
            caches,
            busy: 0,
            waiting: 0,
            error: None,
        };
        Self { pool, state: Mutex::new(state), wake: Condvar::new() }
    }

    /// Runs body(i) for i in 0..n, the long tasks, begun in this order, and everything they add. Returns when all
    /// is done. After the first fault nothing new is begun; it is returned in the end. A small job is done sooner
    /// by few `threads` than all of them can be woken.
    pub fn run(&self, n: usize, threads: usize, body: impl Fn(usize) -> Res + Sync) -> Res {
        let body: &(dyn Fn(usize) -> Res + Sync) = &body;
        {
            let mut s = lock(&self.state);
            // the lifetime goes; nobody calls it any more when the loop below has ended
            s.body = Some(Sent(unsafe {
                core::mem::transmute::<
                    *const (dyn Fn(usize) -> Res + Sync),
                    *const (dyn Fn(usize) -> Res + Sync + 'static),
                >(body)
            }));
            s.next = 0;
            s.count = n;
        }
        let done = self.pool.each(threads.min(self.pool.size()), Priority::Normal, |_| {
            self.work();
            Ok(())
        });
        let mut s = lock(&self.state);
        s.body = None;
        let result = done.and(s.error.take().map_or(Ok(()), Err));
        if result.is_err() {
            // What was not begun because of a fault must not turn up in the next job: it refers to things of this
            // one.
            let forgotten = (core::mem::take(&mut s.teams), core::mem::take(&mut s.short));
            for c in &mut s.caches {
                c.teams.clear();
                c.taken = 0;
            }
            drop(s);
            drop(forgotten);
        }
        result
    }

    /// To be called by tasks. A team is begun by one thread as soon as there is room for it in a cache: more of
    /// them at a time would only make each other wait for the memory. Short tasks come next, they are the end of
    /// something and set memory free, and then the long ones. When nothing else is left, threads join the teams.
    pub fn add_team(&self, team: Arc<dyn Team<'a> + 'a>) {
        heap::enqueue(&mut lock(&self.state).teams, team);
        self.wake.notify_all();
    }
    pub fn add(&self, short: impl FnOnce(&Agenda<'a>) -> Res + Send + 'a) {
        heap::enqueue(&mut lock(&self.state).short, Box::new(short));
        self.wake.notify_one();
    }

    /// Somebody who is not in the pool has begun something for this job that may lead to further tasks. Without this the job could be
    /// over by the time he is done.
    pub fn send_away(&self) {
        lock(&self.state).busy += 1;
    }
    /// He is done with one such thing, and f() says what comes next.
    pub fn come_back(&self, f: impl FnOnce() -> Res) {
        let mut s = lock(&self.state);
        s.busy -= 1; // `perform` counts him while he is here
        drop(self.perform(s, f));
    }

    /// Gives away one of the teams that still wait for room in a cache: the last one, which would have to wait longest. False if there is none.
    pub fn give_away(&self) -> bool {
        let mut s = lock(&self.state);
        let last = if s.error.is_none() { s.teams.iter().rposition(|t| t.may_go()) } else { None };
        let Some(team) = last.and_then(|i| s.teams.remove(i)) else { return false };
        drop(self.perform(s, || team.go(self)));
        true
    }

    /// Calls f() without the lock and notes what goes wrong.
    fn perform<'s>(&'s self, mut s: Guard<'s, 'a>, f: impl FnOnce() -> Res) -> (Guard<'s, 'a>, bool) {
        s.busy += 1;
        drop(s);
        let r = attempt(|| {
            heap::check();
            f()
        });
        let good = r.is_ok();
        let mut s = lock(&self.state);
        if let Err(e) = r {
            Fault::keep(&mut s.error, e);
        }
        s.busy -= 1;
        if s.busy == 0 || !good {
            self.wake.notify_all();
        }
        (s, good)
    }

    /// False if there is no team that a thread near this cache can begin.
    fn begin_team<'s>(&'s self, mut s: Guard<'s, 'a>, cache: usize) -> (Guard<'s, 'a>, bool) {
        let Some(memory) = s.teams.front().map(|t| t.memory()) else { return (s, false) };
        let here = &mut s.caches[cache];
        if here.taken != 0 && here.taken + memory > here.room {
            return (s, false);
        }
        here.taken += memory;
        let team = s.teams.pop_front().unwrap();
        let id = s.begun;
        s.begun += 1;
        s.caches[cache].teams.push(Running { id, team: team.clone(), memory, inside: 0, open: false });
        let (mut s, good) = self.perform(s, || {
            let _near = StayNear::to(&cache_groups()[cache]);
            team.begin()
        });
        if !good {
            return (s, true);
        }
        if let Some(t) = s.caches[cache].teams.iter_mut().find(|t| t.id == id) {
            t.open = true;
        }
        if s.waiting != 0 {
            self.wake.notify_all();
        }
        (self.take_part(s, cache, id, team), true)
    }

    fn join_team<'s>(&'s self, s: Guard<'s, 'a>, cache: usize) -> (Guard<'s, 'a>, bool) {
        let open = s.caches[cache].teams.iter().filter(|t| t.open);
        let Some(best) = open.min_by_key(|t| t.inside) else { return (s, false) };
        let (id, team) = (best.id, best.team.clone());
        (self.take_part(s, cache, id, team), true)
    }

    fn take_part<'s>(
        &'s self, mut s: Guard<'s, 'a>, cache: usize, id: usize, team: Arc<dyn Team<'a> + 'a>,
    ) -> Guard<'s, 'a> {
        let place = |s: &State<'a>| s.caches[cache].teams.iter().position(|t| t.id == id).unwrap();
        let i = place(&s);
        s.caches[cache].teams[i].inside += 1;
        let (mut s, _) = self.perform(s, || {
            let _near = StayNear::to(&cache_groups()[cache]);
            team.work()
        });
        let i = place(&s);
        let me = &mut s.caches[cache].teams[i];
        me.open = false; // nothing left to begin
        me.inside -= 1;
        if me.inside != 0 {
            return s;
        }
        if s.error.is_none() {
            (s, _) = self.perform(s, || team.end(self));
        }
        // Without the lock: it may have a lot of memory to give back. Nobody else has it any more, except for the
        // list.
        let i = place(&s);
        let me = s.caches[cache].teams.swap_remove(i);
        let memory = me.memory;
        (s, _) = self.perform(s, || {
            drop(me);
            drop(team);
            Ok(())
        });
        s.caches[cache].taken -= memory;
        if s.waiting != 0 {
            self.wake.notify_all();
        }
        s
    }

    fn work(&self) {
        let mut s = lock(&self.state);
        loop {
            if s.error.is_none() {
                let cache = cache_here();
                let done;
                (s, done) = self.begin_team(s, cache);
                if done {
                    continue;
                }
                if let Some(task) = s.short.pop_front() {
                    (s, _) = self.perform(s, || task(self));
                    continue;
                }
                if s.next < s.count {
                    let i = s.next;
                    s.next += 1;
                    let body = s.body.unwrap();
                    (s, _) = self.perform(s, || unsafe { (*body.get())(i) });
                    continue;
                }
                let done;
                (s, done) = self.join_team(s, cache);
                if done {
                    continue;
                }
            }
            if s.busy == 0 {
                return;
            }
            s.waiting += 1;
            s = wait(&self.wake, s);
            s.waiting -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    struct Counting<'a> {
        next: AtomicUsize,
        done: AtomicUsize,
        ended: &'a AtomicUsize,
        fail: bool,
    }
    impl<'a> Team<'a> for Counting<'_> {
        fn memory(&self) -> usize {
            1 << 20
        }
        fn begin(&self) -> Res {
            Ok(())
        }
        fn work(&self) -> Res {
            while self.next.fetch_add(1, Ordering::Relaxed) < 100 {
                self.done.fetch_add(1, Ordering::Relaxed);
                if self.fail {
                    return Err(Fault::Damaged);
                }
            }
            Ok(())
        }
        fn end(&self, _: &Agenda<'a>) -> Res {
            assert_eq!(self.done.load(Ordering::Relaxed), 100);
            self.ended.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    #[test]
    fn everything_is_done_once() {
        let pool = Pool::new(6).unwrap();
        let (ended, short) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let agenda = Agenda::new(&pool);
        let team =
            |fail| Arc::new(Counting { next: AtomicUsize::new(0), done: AtomicUsize::new(0), ended: &ended, fail });
        for round in 1..=20 {
            agenda
                .run(10, usize::MAX, |_| {
                    agenda.add_team(team(false));
                    agenda.add(|_| {
                        short.fetch_add(1, Ordering::Relaxed);
                        Ok(())
                    });
                    Ok(())
                })
                .unwrap();
            assert_eq!((ended.load(Ordering::Relaxed), short.load(Ordering::Relaxed)), (10 * round, 10 * round));
        }
        for _ in 0..20 {
            let r = agenda.run(10, usize::MAX, |i| {
                agenda.add_team(team(i == 5));
                Ok(())
            });
            assert!(matches!(r, Err(Fault::Damaged)));
        }
        let before = ended.load(Ordering::Relaxed);
        agenda.run(3, 2, |_| Ok(())).unwrap();
        assert_eq!(ended.load(Ordering::Relaxed), before);
    }
}
