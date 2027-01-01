//! An archive on the server for somebody who reads it for hours, such as a whole PC that is restored. Networks break for a moment now and then, and by that time the drive that it goes to is empty.
//!
//! So whatever could not be read because the connection has gone is asked for once more on a new one, and nobody who reads notices more than that it takes longer. What came before stays as it is, and the same bytes come from the same place: a new connection
//! only counts if the archive over there is still the one that was opened.
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use furl_engine::archive::ledger::FIRST_DATA;
use furl_engine::base::pool::lock;
use furl_engine::{Errc, Error, MadeUp, Result, StopToken};

use crate::far::lost;
use crate::{Far, Link, MOST_DATA};

/// So long it goes on trying, which is enough to put a cable back in or to restart a router.
pub const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// It waits for a moment before it tries again, twice as long every time, and never longer than that.
const LONGEST_PAUSE: Duration = Duration::from_secs(2);
/// So many seconds each try gets to reach the server, and all further ones as many as the last. At first a new one is better than to wait, as a packet may have got lost. But a server that wakes up, or a PC that has a lot to do, can need longer than that for every single answer.
const TRIES: [u64; 4] = [5, 10, 20, 30];
/// So long somebody waits who sits in front of it and has just asked for a backup. That is enough for a server to wake up.
pub const AT_FIRST: Duration = Duration::from_secs(60);

/// How to get to the server. `Errc::NotFound` if it can't be reached: that can change. Any other error but a lost connection is an answer, and stays.
///
/// It gets so much time for this try.
pub type Dial = Box<dyn Fn(Duration) -> Result<Link> + Send + Sync>;

/// How somebody reads who doesn't want to be sent away by a broken connection.
#[derive(Clone)]
pub struct Persistence {
    pub patience: Duration,
    /// Whoever waits for a new connection hears that nobody wants it any more.
    pub stop: StopToken,
    /// True as long as the connection is gone and this tries to get a new one.
    pub is_trying: Arc<AtomicBool>,
}
impl Persistence {
    pub fn new(stop: &StopToken) -> Self {
        Self { patience: PATIENCE, stop: stop.clone(), is_trying: Arc::default() }
    }
    /// Does this until it works, or the patience is over: then the last error comes back. `act`: what there is to do, and how long it may take to reach the server for that. An error in `Err` says that there is no point in trying again.
    pub fn try_to<T>(&self, mut act: impl FnMut(Duration) -> std::result::Result<Result<T>, Error>) -> Result<T> {
        struct Trying<'a>(&'a AtomicBool);
        impl Drop for Trying<'_> {
            fn drop(&mut self) {
                self.0.store(false, Relaxed);
            }
        }
        let trying = Trying(&self.is_trying);
        // from when something went wrong for the first time
        let (mut until, mut pause) = (None::<Instant>, Duration::from_millis(50));
        let mut tries = TRIES.map(Duration::from_secs).into_iter().chain(std::iter::repeat(Duration::from_secs(30)));
        loop {
            let left = until.map_or(self.patience, |until| until.saturating_duration_since(Instant::now()));
            let why = match act(tries.next().unwrap_or_default().min(left.max(pause)))? {
                Ok(done) => return Ok(done),
                Err(why) => why,
            };
            let until = *until.get_or_insert_with(|| Instant::now() + self.patience);
            trying.0.store(true, Relaxed);
            let next = Instant::now() + pause;
            if next >= until {
                return Err(why);
            }
            while Instant::now() < next {
                if self.stop.cancelled() {
                    return Err(Errc::Cancelled.into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            pause = (2 * pause).min(LONGEST_PAUSE);
        }
    }
}

enum Line {
    There(Far),
    Broken,
    /// Nobody tries it any more, and this is why.
    Gone(Error),
}
/// An archive on the server, for `furl_engine::mount`. It can only be read.
pub struct Lasting {
    dial: Dial,
    at: Option<SocketAddr>,
    name: String,
    how: Persistence,
    size: u64,
    /// The header and both pages. What stands on these is there as long as they stay, and the server writes another page for every change.
    start: Vec<u8>,
    line: Mutex<Line>,
}
impl Lasting {
    /// `at`: where the server is, if that is a place on the network.
    pub fn open(dial: Dial, at: Option<SocketAddr>, name: &str, how: Persistence) -> Result<Self> {
        let at_first = Persistence { patience: how.patience.min(AT_FIRST), ..how.clone() };
        let (far, start) = at_first.try_to(|patience| {
            let link = match dial(patience) {
                Err(e) if e.code == Errc::NotFound || is_lost(&e) => return Ok(Err(e)),
                link => link?,
            };
            match link.open(name).and_then(|far| Ok((start_of(&far)?, far))) {
                Err(e) if is_lost(&e) => Ok(Err(e)),
                there => there.map(|(start, far)| Ok((far, start))),
            }
        })?;
        let size = far.size();
        Ok(Self { dial, at, name: name.into(), how, size, start, line: Mutex::new(Line::There(far)) })
    }
    /// A new connection to the same archive. What is in `Err` stays so.
    fn again(&self, patience: Duration) -> std::result::Result<Result<Far>, Error> {
        let link = match (self.dial)(patience) {
            Err(e) if e.code == Errc::NotFound || is_lost(&e) => return Ok(Err(lost())),
            link => link?,
        };
        let opened = link.open(&self.name).and_then(|far| Ok((start_of(&far)?, far)));
        match opened {
            // or the server looks after its old versions just now
            Err(e) if is_lost(&e) || e.code == Errc::AccessDenied => Ok(Err(lost())),
            Err(e) => Err(e),
            Ok((start, far)) if start == self.start && far.size() == self.size => Ok(Ok(far)),
            Ok(_) => {
                let why = "This backup has changed on the backup server in the meantime. Choose it again.";
                Err(Error::new(Errc::Unsupported, why, ""))
            }
        }
    }
    fn read_part(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        // one after the other, as on a single connection. Whoever comes meanwhile waits for the new one as well.
        let mut line = lock(&self.line);
        if let Line::Gone(why) = &*line {
            return Err(why.clone());
        }
        let done = self.how.try_to(|patience| {
            if let Line::Broken = *line {
                match self.again(patience)? {
                    Ok(far) => *line = Line::There(far),
                    Err(e) => return Ok(Err(e)),
                }
            }
            let Line::There(far) = &*line else { return Err(lost()) };
            match far.read_at(offset, to) {
                // all of it once more: nobody knows how much of it was right
                Err(e) if is_lost(&e) => {
                    *line = Line::Broken;
                    Ok(Err(e))
                }
                done => Ok(Ok(done?)),
            }
        });
        if let (Line::Broken, Err(why)) = (&*line, &done) {
            *line = Line::Gone(why.clone());
        }
        done
    }
}
fn start_of(far: &Far) -> Result<Vec<u8>> {
    let mut start = vec![0; FIRST_DATA as usize];
    let n = far.read_at(0, &mut start)?;
    start.truncate(n);
    Ok(start)
}
/// Whether that says that the connection has gone, and not what the server has answered.
pub fn is_lost(e: &Error) -> bool {
    e.code == Errc::Io && e.os_code == 0
}
impl MadeUp for Lasting {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let mut done = 0;
        // Each request by itself: what has come doesn't have to come again. On a line that breaks every few seconds, a large piece would never be there as a whole.
        for part in to.chunks_mut(MOST_DATA) {
            let n = self.read_part(offset + done as u64, part)?;
            done += n;
            if n < part.len() {
                break;
            }
        }
        Ok(done)
    }
    /// What counts never changes as long as somebody reads it, and `again` looks whether it's still the same.
    fn is_still(&self) -> bool {
        true
    }
    fn server(&self) -> Option<SocketAddr> {
        self.at
    }
}
