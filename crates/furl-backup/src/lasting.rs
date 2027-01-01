//! An archive for somebody who reads it for hours, such as a whole PC that is restored. It is on a server, in a shared folder or on a drive with a cable. All of these are gone for a moment now and then, and by that time the drive that it goes to is empty.
//!
//! So whatever could not be read because the connection has gone is asked for once more on a new one, and nobody who reads notices more than that it takes longer. What came before stays as it is, and the same bytes come from the same place: a new connection
//! only counts if the archive over there is still the one that was opened.
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use furl_engine::archive::io::asked_by;
use furl_engine::archive::ledger::FIRST_DATA;
use furl_engine::base::pool::lock;
use furl_engine::{Errc, Error, MadeUp, Result, StopToken};

use crate::far::lost;
use crate::{Link, MOST_DATA};

/// So long it goes on trying, which is enough to put a cable back in or to restart a router.
pub const PATIENCE: Duration = Duration::from_secs(10 * 60);
/// It waits for a moment before it tries again, twice as long every time, and never longer than that.
const LONGEST_PAUSE: Duration = Duration::from_secs(2);
/// So many seconds each try gets to reach the server, and all further ones as many as the last. At first a new one is better than to wait, as a packet may have got lost. But a server that wakes up, or a PC that has a lot to do, can need longer than that for every single answer.
const TRIES: [u64; 4] = [5, 10, 20, 30];
/// So long somebody waits who sits in front of it and has just asked for a backup. That is enough for a server to wake up.
pub const AT_FIRST: Duration = Duration::from_secs(60);

/// What came of a try. In `Ok(Err(..))` is why it didn't work this time, and that can change. An error outside is an answer, and there is no point in trying again.
pub type Tried<T> = std::result::Result<Result<T>, Error>;
/// How to get to the backup: opens it once more. What it opens says with an error for which `is_lost` is true that it is gone, and everything else is an answer.
pub type Dial = Box<dyn Fn(Duration) -> Tried<Arc<dyn MadeUp>> + Send + Sync>;
/// How to get to the server. `Errc::NotFound` if it can't be reached, and that can change.
///
/// Both get so much time for this try.
pub type DialServer = Box<dyn Fn(Duration) -> Result<Link> + Send + Sync>;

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
    pub fn try_to<T>(&self, mut act: impl FnMut(Duration) -> Tried<T>) -> Result<T> {
        struct Trying<'a>(&'a AtomicBool);
        impl Drop for Trying<'_> {
            fn drop(&mut self) {
                self.0.store(false, Relaxed);
            }
        }
        let trying = Trying(&self.is_trying);
        // from when something went wrong for the first time
        let (mut until, mut pause) = (None::<Instant>, Duration::from_millis(50));
        let mut tries = (0..).map(|n: usize| Duration::from_secs(TRIES[n.min(TRIES.len() - 1)]));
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
            // or only the job that reads just now has been cancelled
            let job = asked_by();
            while Instant::now() < next {
                if self.stop.cancelled() || job.cancelled() {
                    return Err(Errc::Cancelled.into());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            pause = (2 * pause).min(LONGEST_PAUSE);
        }
    }
}

enum Line {
    /// With a number, as several threads can find out that the same one is gone.
    There(u64, Arc<dyn MadeUp>),
    Broken(u64),
    /// Nobody tries it any more, and this is why.
    Gone(Error),
}
/// An archive that can be gone for a while, for `furl_engine::mount`. It can only be read.
pub struct Lasting {
    dial: Dial,
    at: Option<SocketAddr>,
    how: Persistence,
    size: u64,
    /// The header and both pages, which nobody asks for again. What stands on these is there as long as they stay, and whoever adds a version writes another page.
    start: Vec<u8>,
    line: Mutex<Line>,
}
impl Lasting {
    /// One on a server. `at`: where that is, if it is a place on the network.
    pub fn open(dial: DialServer, at: Option<SocketAddr>, name: &str, how: Persistence) -> Result<Self> {
        let (name, is_open) = (name.to_string(), AtomicBool::new(false));
        let dial = move |patience: Duration| {
            // whoever has read from it hears in the end that the connection was lost, and not where the last try has ended
            let gone = |e: Error| Ok(Err(if is_open.load(Relaxed) { lost() } else { e }));
            let link = match dial(patience) {
                Err(e) if e.code == Errc::NotFound || is_lost(&e) => return gone(e),
                link => link?,
            };
            match link.open(&name) {
                Err(e) if is_lost(&e) => gone(e),
                // it was open before, so the server looks after its old versions just now
                Err(e) if e.code == Errc::AccessDenied && is_open.load(Relaxed) => gone(e),
                Err(e) => Err(e),
                Ok(far) => {
                    is_open.store(true, Relaxed);
                    Ok(Ok(Arc::new(far) as Arc<dyn MadeUp>))
                }
            }
        };
        Self::of(Box::new(dial), at, how)
    }
    /// Wherever it is.
    pub fn of(dial: Dial, at: Option<SocketAddr>, how: Persistence) -> Result<Self> {
        let at_first = Persistence { patience: how.patience.min(AT_FIRST), ..how.clone() };
        let (there, start) = at_first.try_to(|patience| with_start(dial(patience)?))?;
        let size = there.size();
        Ok(Self { dial, at, how, size, start, line: Mutex::new(Line::There(0, there)) })
    }
    /// Where to read just now. Gets a new one if the last one is gone, and everybody else waits for that as well.
    fn there(&self, patience: Duration) -> Tried<(u64, Arc<dyn MadeUp>)> {
        let mut line = lock(&self.line);
        let number = match &*line {
            Line::There(number, there) => return Ok(Ok((*number, there.clone()))),
            Line::Gone(why) => return Err(why.clone()),
            Line::Broken(number) => number + 1,
        };
        match with_start((self.dial)(patience)?)? {
            Err(e) => Ok(Err(e)),
            Ok((there, start)) if start == self.start && there.size() == self.size => {
                *line = Line::There(number, there.clone());
                Ok(Ok((number, there)))
            }
            Ok(_) => {
                let why = "This backup has changed in the meantime. Choose it again.";
                Err(Error::new(Errc::Unsupported, why, ""))
            }
        }
    }
    fn read_part(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let done = self.how.try_to(|patience| {
            let (number, there) = match self.there(patience)? {
                Ok(there) => there,
                Err(e) => return Ok(Err(e)),
            };
            match there.read_at(offset, to) {
                // all of it once more: nobody knows how much of it was right
                Err(e) if is_lost(&e) => {
                    let mut line = lock(&self.line);
                    if matches!(&*line, Line::There(now, _) if *now == number) {
                        *line = Line::Broken(number);
                    }
                    Ok(Err(e))
                }
                done => Ok(Ok(done?)),
            }
        });
        if let Err(why) = &done {
            let mut line = lock(&self.line);
            // if only this job was cancelled, whoever reads next may have more patience
            let is_over = why.code != Errc::Cancelled || self.how.stop.cancelled();
            if let Line::Broken(_) = &*line
                && is_over
            {
                *line = Line::Gone(why.clone());
            }
        }
        done
    }
}
/// And how it begins.
fn with_start(there: Result<Arc<dyn MadeUp>>) -> Tried<(Arc<dyn MadeUp>, Vec<u8>)> {
    let there = match there {
        Ok(there) => there,
        Err(e) => return Ok(Err(e)),
    };
    let mut start = vec![0; FIRST_DATA as usize];
    match there.read_at(0, &mut start) {
        Err(e) if is_lost(&e) => Ok(Err(e)),
        n => {
            start.truncate(n?);
            Ok(Ok((there, start)))
        }
    }
}
/// Whether that says that the connection is gone, and not what the server has answered.
pub fn is_lost(e: &Error) -> bool {
    e.code == Errc::Io && e.os_code == 0
}
impl MadeUp for Lasting {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        // As it was at first, like the size. Somebody may have added a version since then, and a page that tells of something behind the end would look like damage.
        if let Some(start) = self.start.get(offset as usize..).and_then(|x| x.get(..to.len())) {
            to.copy_from_slice(start);
            return Ok(to.len());
        }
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
