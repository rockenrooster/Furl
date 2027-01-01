//! Who reads a backup on a server through this service just now. No window gets the key of this PC, so each of them asks the service for what it needs (`pipe`, `furl_backup::pass`).
//!
//! Nobody is in the way of a backup: that only adds behind what counts already, so both go on. But as long as somebody has an archive open, the server can't take old versions out of it and doesn't go to sleep. So nobody has one open longer than he needs it: a window that asks
//! for nothing for a minute loses its connection, and gets another one as soon as it does.
use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use furl_engine::StopToken;

use crate::log;

/// So long can a window ask for nothing.
pub const IDLE: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 60 });
/// So many windows can read at a time, and so many of one person. There are only so many ends of the pipe, and the window of Furl Backup needs some of them.
const MOST: usize = 4;
const MOST_OF_ONE: usize = 2;
/// Nobody waits longer for somebody to go who has been sent away. He may be waiting for a server that doesn't answer.
const LAST_WORDS: Duration = Duration::from_secs(5);

struct Reader {
    number: u64,
    /// The backup.
    id: u32,
    /// In whose name the program runs (SID).
    who: String,
    /// When he asked for something the last time.
    asked: Instant,
    /// He has been sent away.
    stop: StopToken,
}
#[derive(Default)]
struct All {
    there: Vec<Reader>,
    count: u64,
}
#[derive(Default)]
pub struct Readers {
    all: Mutex<All>,
    somebody_has_left: Condvar,
}
impl Readers {
    fn lock(&self) -> MutexGuard<'_, All> {
        self.all.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// None if there are too many. `name`: what the backup is called, for the log.
    pub fn enter(self: &Arc<Self>, id: u32, who: &str, name: &str) -> Option<Reading> {
        let mut all = self.lock();
        if all.there.len() >= MOST || all.there.iter().filter(|x| x.who == who).count() >= MOST_OF_ONE {
            return None;
        }
        all.count += 1;
        let (number, stop) = (all.count, StopToken::new());
        let (who, asked) = (who.to_string(), Instant::now());
        all.there.push(Reader { number, id, who, asked, stop: stop.clone() });
        let (name, bytes) = (name.to_string(), AtomicU64::new(0));
        Some(Reading { readers: self.clone(), number, stop, name, began: asked, bytes })
    }
    /// Backups out of which somebody has got something within the last minute.
    pub fn read_now(&self) -> Vec<u32> {
        self.lock().there.iter().filter(|x| x.asked.elapsed() < IDLE).map(|x| x.id).collect()
    }
    /// Whether somebody has this backup open, if he asks for something or not.
    pub fn is_there(&self, id: u32) -> bool {
        self.lock().there.iter().any(|x| x.id == id)
    }
    /// Ends the connections of all who read this backup, and waits until they are gone.
    pub fn send_away(&self, id: u32) {
        let until = Instant::now() + LAST_WORDS;
        let mut all = self.lock();
        while all.there.iter().any(|x| x.id == id) {
            all.there.iter().filter(|x| x.id == id).for_each(|x| x.stop.stop());
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            all = self.somebody_has_left.wait_timeout(all, left).unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}
/// Somebody who reads, for as long as this is there.
pub struct Reading {
    readers: Arc<Readers>,
    number: u64,
    stop: StopToken,
    name: String,
    began: Instant,
    bytes: AtomicU64,
}
impl Reading {
    /// He asks for so many bytes. An error if he has been sent away.
    pub fn asks(&self, bytes: usize) -> io::Result<()> {
        if self.stop.cancelled() {
            return Err(ErrorKind::ConnectionAborted.into());
        }
        self.bytes.fetch_add(bytes as u64, Relaxed);
        let mut all = self.readers.lock();
        all.there.iter_mut().filter(|x| x.number == self.number).for_each(|x| x.asked = Instant::now());
        Ok(())
    }
    /// Says when he has to go, and ends whatever he waits for.
    pub fn stop(&self) -> StopToken {
        self.stop.clone()
    }
    pub fn name(&self) -> &str {
        &self.name
    }
}
impl Drop for Reading {
    fn drop(&mut self) {
        self.readers.lock().there.retain(|x| x.number != self.number);
        self.readers.somebody_has_left.notify_all();
        let (bytes, seconds) = (self.bytes.load(Relaxed), self.began.elapsed().as_secs());
        // nobody gets to read if the server can't be reached, and that has a line of its own
        if bytes != 0 {
            let why = if self.stop.cancelled() { ", and had to go" } else { "" };
            log::note(&format!(
                "\"{}\" isn't read any more after {seconds} s and {} MB{why}",
                self.name,
                bytes / 1_000_000
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn who_gets_in() {
        let readers = Arc::<Readers>::default();
        let anna: Vec<_> = (0..2).map(|_| readers.enter(1, "Anna", "A").unwrap()).collect();
        assert!(readers.enter(1, "Anna", "A").is_none(), "she has two already");
        let ben: Vec<_> = (0..2).map(|_| readers.enter(2, "Ben", "A").unwrap()).collect();
        assert!(readers.enter(3, "Cleo", "A").is_none(), "there is no room for a fifth");
        drop(anna);
        assert!(readers.enter(3, "Cleo", "A").is_some() && readers.read_now() == [2, 2]);
        drop(ben);
        assert!(readers.read_now().is_empty());
    }
    #[test]
    fn who_has_to_go() {
        let readers = Arc::<Readers>::default();
        let (one, other) = (readers.enter(1, "Anna", "A").unwrap(), readers.enter(2, "Anna", "A").unwrap());
        std::thread::scope(|scope| {
            scope.spawn(move || {
                while one.asks(1).is_ok() {
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            readers.send_away(1);
        });
        assert!(other.asks(1).is_ok() && readers.read_now() == [2], "the other backup is none of its business");
        std::thread::sleep(IDLE);
        assert!(readers.read_now().is_empty(), "he only has it open");
        other.asks(1).unwrap();
        assert_eq!(readers.read_now(), [2]);
        // one that doesn't go isn't waited for
        let began = Instant::now();
        readers.send_away(2);
        assert!(began.elapsed() >= LAST_WORDS && other.asks(1).is_err());
    }
}
