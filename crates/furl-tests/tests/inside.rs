//! What the engine stands on: tasks that add tasks, memory that is handed on, files seen through several windows.
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering::SeqCst};

use furl_engine::archive::io::{File, Mapping, set_part_size};
use furl_engine::base::agenda::{Agenda, Team};
use furl_engine::base::memory::{self, Arena};
use furl_engine::base::per_thread::PerThread;
use furl_engine::base::pool::{Pool, Priority};
use furl_engine::base::{Fault, Res};
use furl_tests::*;

#[derive(Default)]
struct Count {
    tasks: AtomicUsize,
    begun: AtomicUsize,
    ended: AtomicUsize,
    portions: AtomicUsize,
}
struct Together<'a> {
    count: &'a Count,
    left: AtomicI64,
    big: bool,
}
impl<'a> Team<'a> for Together<'a> {
    fn memory(&self) -> usize {
        if self.big { 1 << 40 } else { 5 << 20 }
    }
    fn begin(&self) -> Res {
        self.count.begun.fetch_add(1, SeqCst);
        Ok(())
    }
    fn work(&self) -> Res {
        while self.left.fetch_sub(1, SeqCst) > 0 {
            if self.count.portions.fetch_add(1, SeqCst) % 7 == 0 {
                std::thread::yield_now();
            }
        }
        Ok(())
    }
    fn end(&self, agenda: &Agenda<'a>) -> Res {
        self.count.ended.fetch_add(1, SeqCst);
        let count = self.count;
        agenda.add(move |_| {
            count.tasks.fetch_add(1, SeqCst);
            Ok(())
        });
        Ok(())
    }
}
/// Tasks that add tasks: all of them have to run exactly once, whatever the number of threads, and an error in one of them must
/// end the whole thing instead of leaving somebody waiting.
#[test]
fn tasks_that_add_tasks() {
    let mut rng = Rng::new("agenda");
    for round in 0..or_long(300, 3000) {
        let (threads, n) = (1 + rng.below(12), rng.below(40));
        let fatal = if round % 3 != 0 { usize::MAX } else { rng.below(60) };
        let (teams, portions) = (rng.below(4), 1 + rng.below(50));
        let (pool, count) = (Pool::new(threads as u32).unwrap(), Count::default());
        let count = &count;
        let one = || _ = count.tasks.fetch_add(1, SeqCst);
        let agenda = Agenda::new(&pool);
        let result = agenda.run(n, usize::MAX, |i| {
            one();
            if i == fatal {
                return Err(Fault::Damaged);
            }
            for k in 0..teams {
                let left = AtomicI64::new(portions as i64);
                agenda.add_team(Arc::new(Together { count, left, big: (i + k) % 2 != 0 }));
            }
            agenda.add(move |agenda| {
                count.tasks.fetch_add(1, SeqCst);
                if i + 40 == fatal {
                    return Err(Fault::Damaged);
                }
                agenda.add(|_| {
                    count.tasks.fetch_add(1, SeqCst);
                    Ok(())
                });
                Ok(())
            });
            Ok(())
        });
        let what = format!("round {round} with {threads} threads");
        let expected = fatal < n || (fatal >= 40 && fatal != usize::MAX && fatal - 40 < n);
        assert_eq!(result.is_err(), expected, "{what}: errors come out");
        if expected {
            continue;
        }
        let read = |x: &AtomicUsize| x.load(SeqCst);
        assert_eq!(read(&count.tasks), n * (3 + teams), "{what}: every task once");
        assert_eq!((read(&count.begun), read(&count.ended)), (n * teams, n * teams), "{what}: every team once");
        assert_eq!(read(&count.portions), n * teams * portions, "{what}: every portion once");
    }
}

struct Taken {
    at: *mut u8,
    size: usize,
    mark: u8,
}
impl Taken {
    /// The ends and some places in between: enough to notice when something overlaps.
    fn places(&self) -> impl Iterator<Item = *mut u8> {
        (0..self.size).step_by(4096).chain([self.size - 1]).map(|i| unsafe { self.at.add(i) })
    }
    fn new(size: usize, mark: u8) -> Self {
        let taken = Self { at: memory::take(size), size, mark };
        assert_eq!(taken.at as usize % 64, 0, "aligned");
        taken.places().for_each(|p| unsafe { p.write(mark) });
        taken
    }
    fn give(self) {
        assert!(self.places().all(|p| unsafe { p.read() } == self.mark), "contents stay");
        unsafe { memory::give(self.at, self.size) };
    }
}
fn exercise(rng: &mut Rng, steps: usize, most: usize, like_a_pile: bool) {
    let mut all: Vec<Taken> = Vec::new();
    for _ in 0..steps {
        if all.is_empty() || rng.below(5) < 3 {
            let most = 1 + rng.below(most);
            all.push(Taken::new(1 + rng.below(most), rng.number() as u8));
        } else {
            let k = if like_a_pile { all.len() - 1 } else { rng.below(all.len()) };
            all.remove(k).give();
        }
    }
    all.into_iter().for_each(Taken::give);
}
/// Blocks of memory that are given back and handed out again, and the stretches that tasks use one after the other: no two of
/// them may overlap, whatever their sizes and the order they are given back in.
#[test]
fn memory_that_is_handed_on() {
    let mut rng = Rng::new("memory");
    for round in 0..or_long(20, 200) {
        let r = &mut rng;
        exercise(r, 60, if round % 4 != 0 { 3_000_000 } else { 60_000_000 }, false);
        let arena = Arena::default();
        for _ in 0..3 {
            let _use = unsafe { arena.enter() };
            exercise(r, 60, 6_000_000, true);
            exercise(r, 30, 3_000_000, false);
            let _outside = memory::outside();
            exercise(r, 10, 1_000_000, false);
        }
        {
            // more than there is room for comes from elsewhere
            let _use = unsafe { arena.enter() };
            exercise(r, 8, 100_000_000, false);
        }
        if round % 5 == 0 {
            Pool::new(3).unwrap().trim_memory();
        }
    }
}

/// What threads of a pool have for themselves is gone when the pool is.
#[test]
fn what_threads_have_for_themselves() {
    static ALIVE: AtomicUsize = AtomicUsize::new(0);
    struct Tracked;
    impl Default for Tracked {
        fn default() -> Self {
            ALIVE.fetch_add(1, SeqCst);
            Self
        }
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            ALIVE.fetch_sub(1, SeqCst);
        }
    }
    thread_local!(static OWN: PerThread<Tracked> = const { PerThread::new() });
    let used = AtomicUsize::new(0);
    {
        let pool = Pool::new(6).unwrap();
        let body = |_| {
            PerThread::with(&OWN, |_| used.fetch_add(1, SeqCst));
            Ok(())
        };
        pool.each_apart(500, Priority::Normal, body).unwrap();
        assert_eq!(used.load(SeqCst), 500);
        assert!((1..=6).contains(&ALIVE.load(SeqCst)), "one for each thread");
    }
    assert_eq!(ALIVE.load(SeqCst), 0, "all are gone with the pool");
}

/// Files that are filled through several views, which are let go of one by one while others are still in use.
#[test]
fn views_of_a_file() {
    let (s, mut rng) = (Scratch::new("views"), Rng::new("views"));
    for part in [1u64 << 20, 16 << 20] {
        set_part_size(part);
        for size in [300_000, part - 1, part, part + 1, 2 * part, 3 * part - 4096, 3 * part + 5000] {
            let data: Vec<u8> =
                (0..size.div_ceil(8)).flat_map(|i| (i * 8).wrapping_mul(0x9e37_79b9_7f4a_7c15).to_le_bytes()).collect();
            let (data, path) = (&data[..size as usize], s.join("file"));
            let file = File::create(&path, true).unwrap();
            let Some(map) = Mapping::in_parts(&file, size).unwrap() else { return }; // not on this disk
            let views = size.div_ceil(part) as usize;
            let mut order: Vec<usize> = (0..views).collect();
            (1..views).rev().for_each(|i| order.swap(i, rng.below(i + 1)));
            let piece = |v: usize, most: u64| {
                let at = v as u64 * part;
                (at, &data[at as usize..(at + most.min(size - at)) as usize])
            };
            for &v in &order {
                let (at, bytes) = piece(v, part);
                assert!(unsafe { map.put(at, bytes) });
            }
            for k in 0..rng.below(views + 1) {
                map.let_go(order[k]);
                for &v in &order[k + 1..] {
                    let (at, bytes) = piece(v, 4096);
                    let there = unsafe { std::slice::from_raw_parts(map.data().add(at as usize), bytes.len()) };
                    assert!(there == bytes, "the others are still there");
                }
            }
            drop(map);
            drop(file);
            assert!(load(&path) == data, "all of it has arrived");
        }
    }
    set_part_size(16 << 20);
}

/// What the graphics card makes of sorted blocks, if there is one that can do it, both with votes of 64 and of 32.
#[cfg(windows)]
#[test]
fn blocks_from_the_card() {
    use furl_engine::base::Buffer;
    use furl_engine::card::Helper;
    use furl_engine::card::vulkan::{Card, undo};
    use furl_engine::codec::bwt::{self, MAX_BLOCK, MAX_LANES};
    let (mut rng, mut content, mut space) = (Rng::new("card"), Content::new("card"), bwt::Workspace::default());
    for size in [64, 32] {
        let Some(card) = Card::open(Some(size)).filter(|card| card.grow()) else {
            println!("there is no card with groups of {size}");
            continue;
        };
        let mut sizes: Vec<usize> =
            [1, 2, 3, 4, 5, 63, 64, 65, 255, 4095, 4096, 4097, 8192, 65_537, MAX_BLOCK - 1, MAX_BLOCK].into();
        sizes.extend((0..or_long(12, 100)).map(|_| 1 + rng.size(3_000_000)));
        for n in sizes {
            let text = if rng.one_in(2) { hard_content(n, &mut rng) } else { content.any(n) };
            let lanes = if rng.one_in(2) { MAX_LANES } else { 1 + rng.below(MAX_LANES) };
            let what = format!("{n} bytes, {lanes} chains, groups of {size}");
            let mut from = Buffer::copy_of(&text);
            from.clear_slack();
            let (mut sorted, mut starts) = (Buffer::<u8>::with_size(n), vec![0; lanes]);
            unsafe { bwt::forward(from.ptr(), n, sorted.mut_ptr(), &mut starts, &mut space) };
            // it may only be wrong about the time it takes
            let back = undo(&card, &sorted, &starts).unwrap_or_else(|| panic!("{what}: failed"));
            assert!(back == text, "{what}: something else");
            // whatever the symbols are, all it does is to make something else of them
            if n < 100_000 {
                (0..1 + rng.below(9)).for_each(|_| sorted[rng.below(n)] = rng.number() as u8);
                if bwt::plausible(n, &starts) {
                    _ = undo(&card, &sorted, &starts);
                    while card.take().is_some() {}
                    card.give_back(0);
                }
            }
        }
    }
}
