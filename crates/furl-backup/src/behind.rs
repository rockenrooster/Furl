//! Writes what a PC adds in a thread of its own, in large pieces, while the next ones come in already. With every piece of a megabyte on the disk before the PC hears that it can send another one, a slow disk decides how long each of them
//! is on its way, and a fast network and the PC wait for it most of the time.
//!
//! Nothing of that has to be on the disk as soon as the PC hears that the server has it: it only counts with a page, and `Kept::commit` waits for all of it first. If anything goes wrong, whoever adds the next piece hears of it, or the
//! page is refused.
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use furl_engine::archive::io::File;
use furl_engine::base::pool::{lock, wait};
use furl_engine::base::{Fault, Res, heap};

/// Disks are quickest with pieces of about this size, one behind the other.
const PIECE: usize = 8 << 20;
/// So much waits in memory at most. That is for each PC that saves something just now.
const MOST: usize = 4 * PIECE;

#[derive(Default)]
struct State {
    /// Where each of these goes, and the file itself: whoever has nothing to write doesn't have it open either, or the next one who wants to add something would hear that it's in use. The last one may still grow.
    waiting: VecDeque<(Arc<File>, u64, Vec<u8>)>,
    /// In there, and what is being written.
    bytes: usize,
    fault: Option<Fault>,
    is_over: bool,
}
#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    news: Condvar,
}
/// As soon as this is gone, nothing is written any more, not even what was still waiting.
pub struct Behind {
    shared: Arc<Shared>,
    file: Arc<File>,
    /// None if there was no memory for it. Then everything is written at once.
    thread: Option<JoinHandle<()>>,
}
impl Behind {
    pub fn new(file: Arc<File>) -> Self {
        let shared = Arc::new(Shared::default());
        let its = shared.clone();
        let thread = std::thread::Builder::new().name("furl writes".into()).spawn(move || its.write_all()).ok();
        Self { shared, file, thread }
    }
    /// It comes behind all that was added so far.
    pub fn add(&self, place: u64, data: &[u8]) -> Res {
        if self.thread.is_none() {
            return Ok(self.file.write_at(place, data)?);
        }
        let mut s = lock(&self.shared.state);
        while s.bytes != 0 && s.bytes + data.len() > MOST && s.fault.is_none() {
            s = wait(&self.shared.news, s);
        }
        if let Some(why) = s.fault.take() {
            s.fault = Some(Fault::Cancelled);
            return Err(why);
        }
        if s.waiting.back().is_none_or(|(_, _, piece)| piece.len() + data.len() > PIECE) {
            let mut piece = Vec::new();
            let has_room = heap::prepared(|| piece.try_reserve_exact(PIECE.max(data.len()))).is_ok()
                && heap::prepared(|| s.waiting.try_reserve(1)).is_ok();
            if !has_room {
                drop(s);
                self.settle()?;
                return Ok(self.file.write_at(place, data)?);
            }
            s.waiting.push_back((self.file.clone(), place, piece));
        }
        // there is room for that in every piece
        s.waiting.back_mut().expect("there is one now").2.extend_from_slice(data);
        s.bytes += data.len();
        self.shared.news.notify_all();
        Ok(())
    }
    /// Waits until all of it is written, or says why it can't be.
    pub fn settle(&self) -> Res {
        let mut s = lock(&self.shared.state);
        while s.bytes != 0 && s.fault.is_none() {
            s = wait(&self.shared.news, s);
        }
        match s.fault.take() {
            None => Ok(()),
            Some(why) => {
                // there is a hole now, so nothing that comes after that can count
                s.fault = Some(Fault::Cancelled);
                Err(why)
            }
        }
    }
}
impl Shared {
    fn write_all(&self) {
        let mut s = lock(&self.state);
        loop {
            while s.waiting.is_empty() && !s.is_over {
                s = wait(&self.news, s);
            }
            if s.is_over {
                return;
            }
            let Some((file, place, piece)) = s.waiting.pop_front() else { continue };
            drop(s);
            let done = file.write_at(place, &piece);
            drop(file);
            s = lock(&self.state);
            s.bytes -= piece.len();
            if let Err(why) = done {
                s.fault = Some(why.into());
                s.waiting.clear();
                s.bytes = 0;
                s.is_over = true;
            }
            self.news.notify_all();
        }
    }
}
impl Drop for Behind {
    /// Whoever cuts off what doesn't count does that after this, so nothing may be written any more.
    fn drop(&mut self) {
        let is_writing = {
            let mut s = lock(&self.shared.state);
            s.is_over = true;
            s.waiting.clear();
            s.bytes != 0
        };
        self.shared.news.notify_all();
        // otherwise it ends by itself
        self.thread.take().filter(|_| is_writing).map(JoinHandle::join);
    }
}
