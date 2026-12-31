//! A graphics card that makes mistakes when it is told to.
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Duration;

use furl_engine::base::Buffer;
use furl_engine::card::{self, Helper, LIMITS, Open, Program, has_failed};
use furl_engine::codec::bwt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mistake {
    None,
    /// It is only there when nobody waits for it any more.
    Late,
    NotThere,
    /// All of these from the third block on.
    Begin,
    Finish,
    End,
    Letter,
    /// It has room for a single block, and the first one takes its time.
    Slow,
    /// The first block never gets done, and at some time it says so, as after a wait that has been too long.
    Hangs,
}
impl Mistake {
    pub const ALL: [Self; 9] = [
        Self::None,
        Self::Late,
        Self::NotThere,
        Self::Begin,
        Self::Finish,
        Self::End,
        Self::Letter,
        Self::Slow,
        Self::Hangs,
    ];
}

/// It has the processor do the work.
pub struct Pretended {
    how: Mistake,
    made: AtomicUsize,
    free: Mutex<Vec<usize>>,
    /// Of every place the text and where its chains end.
    places: [Mutex<(Buffer<u8>, Vec<u32>)>; 3],
    begun: AtomicU32,
}
static HOW: Mutex<Mistake> = Mutex::new(Mistake::None);
static DONE: AtomicU32 = AtomicU32::new(0);
/// Milliseconds that a slow card takes for its first block. Long enough for a test to do something meanwhile; the fuzzer, which waits for hundreds of them, takes less.
pub static PAUSE: AtomicU64 = AtomicU64::new(400);
/// Cards that are open, and blocks that somebody waits for right now.
static OPEN: AtomicUsize = AtomicUsize::new(0);
static WAITING: AtomicUsize = AtomicUsize::new(0);
impl Pretended {
    /// For as long as the result lives, all blocks of so many symbols or more may go to a card: this one, or the one that the PC has indeed. This one hardly takes memory, so it is there on small PCs as well.
    pub fn card(how: Option<Mistake>, least: u64, program: Program) -> Card {
        let memory = if how.is_some() { 0 } else { LIMITS.memory.load(Relaxed) };
        let before = limits().map(|x| x.load(Relaxed));
        limits().into_iter().zip([least, least, memory]).for_each(|(x, new)| x.store(new, Relaxed));
        if let Some(how) = how {
            *HOW.lock().unwrap_or_else(|e| e.into_inner()) = how;
        }
        has_failed();
        DONE.store(0, Relaxed);
        card::pretend(how.map(|_| Self::open as Open).or_else(card::real), program);
        Card(before)
    }
    /// How many this one has done.
    pub fn blocks() -> u32 {
        DONE.load(Relaxed)
    }
    /// How many cards nobody has closed yet.
    pub fn still_open() -> usize {
        OPEN.load(Relaxed)
    }
    /// Whether somebody waits for a block that takes its time.
    pub fn is_at_work() -> bool {
        WAITING.load(Relaxed) != 0
    }
    fn open() -> Option<Box<dyn Helper>> {
        let how = *HOW.lock().unwrap_or_else(|e| e.into_inner());
        if how == Mistake::Late {
            std::thread::sleep(Duration::from_millis(300));
        }
        let (made, begun) = (AtomicUsize::new(0), AtomicU32::new(0));
        OPEN.fetch_add(1, Relaxed);
        let card = Self { how, made, free: Mutex::default(), places: Default::default(), begun };
        (how != Mistake::NotThere && card.grow()).then(|| Box::new(card) as _)
    }
    fn wrong(&self, how: Mistake) -> bool {
        self.how == how && self.begun.load(Relaxed) > 2
    }
}
impl Drop for Pretended {
    fn drop(&mut self) {
        OPEN.fetch_sub(1, Relaxed);
    }
}
fn limits() -> [&'static AtomicU64; 3] {
    [&LIMITS.symbols, &LIMITS.block, &LIMITS.memory]
}
pub struct Card([u64; 3]);
impl Drop for Card {
    fn drop(&mut self) {
        card::pretend(None, Program::EndsSoon);
        has_failed();
        for (x, before) in limits().into_iter().zip(self.0) {
            x.store(before, Relaxed);
        }
    }
}
impl Helper for Pretended {
    fn grow(&self) -> bool {
        let k = self.made.fetch_add(1, Relaxed);
        let room = if matches!(self.how, Mistake::Slow | Mistake::Hangs) { 1 } else { self.places.len() };
        if k < room {
            self.give_back(k);
        }
        k < room
    }
    fn has_room(&self) -> bool {
        !self.free.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
    }
    fn take(&self) -> Option<usize> {
        self.free.lock().unwrap_or_else(|e| e.into_inner()).pop()
    }
    fn begin(&self, place: usize, sorted: &[u8], starts: &[u32]) -> bool {
        self.begun.fetch_add(1, Relaxed);
        let n = sorted.len();
        let (mut from, mut text) = (Buffer::copy_of(sorted), Buffer::<u8>::with_size(n));
        from.clear_slack();
        text.clear_slack();
        // chains that lead somewhere else are no mistake of the card
        unsafe { bwt::inverse(from.ptr(), n, starts, text.mut_ptr(), &mut Default::default()) };
        let mut ends: Vec<u32> = starts[1..].iter().map(|s| s.wrapping_sub(1)).chain([0]).collect();
        if self.wrong(Mistake::End) {
            ends[0] ^= 1;
        }
        if self.wrong(Mistake::Letter) {
            text[n / 3] ^= 1;
        }
        *self.places[place].lock().unwrap_or_else(|e| e.into_inner()) = (text, ends);
        !self.wrong(Mistake::Begin)
    }
    fn finish(&self, _: usize) -> bool {
        if matches!(self.how, Mistake::Slow | Mistake::Hangs) && self.begun.load(Relaxed) == 1 {
            WAITING.fetch_add(1, Relaxed);
            std::thread::sleep(Duration::from_millis(PAUSE.load(Relaxed)));
            WAITING.fetch_sub(1, Relaxed);
            return self.how == Mistake::Slow;
        }
        !self.wrong(Mistake::Finish)
    }
    fn text(&self, place: usize) -> &[u8] {
        let text: *const [u8] = &self.places[place].lock().unwrap_or_else(|e| e.into_inner()).0[..];
        unsafe { &*text } // the place belongs to whoever asks
    }
    fn end(&self, place: usize, chain: usize) -> u32 {
        self.places[place].lock().unwrap_or_else(|e| e.into_inner()).1[chain]
    }
    fn give_back(&self, place: usize) {
        DONE.fetch_add(u32::from(self.begun.load(Relaxed) != 0), Relaxed);
        self.free.lock().unwrap_or_else(|e| e.into_inner()).push(place);
    }
    fn fail(&self) {
        self.free.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}
