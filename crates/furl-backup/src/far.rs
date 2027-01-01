//! The PC's side: a connection to the server, and an archive over there as a file that Furl's engine can work with.
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use furl_engine::archive::ledger::{FIRST_DATA, PAGE};
use furl_engine::base::pool::lock;
use furl_engine::{Errc, Error, Keep, MadeUp, Result};

use crate::pairing::{PROOF, is_same, proofs};
use crate::wire::{Ask, Hello, MOST_DATA, MOST_NAME, Message, Said};
use crate::{About, Code, Fingerprint};

/// What people hear if the connection breaks.
pub const LOST: &str = "The connection to the backup server was lost.";
/// `Errc::Io` with the `os_code` 0, and nothing else is: after that the engine asks for nothing any more. The code that the system has for it stays out of here, because some of these would pass for a bad place on a disk.
pub(crate) fn lost() -> Error {
    Error::new(Errc::Io, LOST, "")
}

/// Anything that goes both ways.
trait Line: Read + Write + Send {}
impl<T: Read + Write + Send> Line for T {}

/// An archive on the server.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Backup {
    pub name: String,
    /// In bytes.
    pub size: u64,
}

/// Keeps a connection below a speed that somebody has chosen.
#[derive(Default)]
struct Pace {
    /// Bytes a second, 0 for no limit.
    most: u64,
    /// Until then all that has gone through already would have taken.
    until: Option<Instant>,
}
impl Pace {
    /// So many bytes have gone through by now.
    fn count(&mut self, bytes: usize, now: Instant) {
        if self.most != 0 {
            // whoever was slow for a while doesn't get to be quicker for it later
            let from = self.until.map_or(now, |until| until.max(now));
            self.until = Some(from + Duration::from_secs_f64(bytes as f64 / self.most as f64));
        }
    }
    fn left(&self, now: Instant) -> Duration {
        self.until.map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
    }
}

/// A connection to the server, for one thing after the other.
pub struct Link {
    /// Gone as soon as anything goes wrong with it: nobody knows then what the next bytes would be about.
    line: Option<Box<dyn Line>>,
    message: Message,
    pace: Pace,
    /// Which Furl the server has, like `VERSION_NUMBER`.
    pub program: u32,
}
impl Link {
    /// Finds out whether the two understand each other.
    pub fn new(line: impl Read + Write + Send + 'static) -> Result<Self> {
        let mut line: Box<dyn Line> = Box::new(line);
        let hello = Hello::send(&mut line).and_then(|()| Hello::receive(&mut line)).map_err(|_| lost())?;
        match Hello::obstacle(&Hello::OWN, &hello) {
            Some(why) => Err(Error::new(Errc::Unsupported, why, "")),
            None => Ok(Self {
                line: Some(line),
                message: Message::default(),
                pace: Pace::default(),
                program: hello.program,
            }),
        }
    }
    /// From now on no more than so many bytes a second go through, both ways together. 0: as many as there can be.
    pub fn limit(&mut self, bytes_a_second: u64) {
        self.pace = Pace { most: bytes_a_second, until: None };
    }
    /// Asks for something, and waits for the answer. `most`: how many bytes that has at most.
    fn ask(&mut self, ask: Ask, parts: &[&[u8]], most: usize) -> Result<&[u8]> {
        // it only comes back if all has gone well, whatever happens in between
        let mut line = self.line.take().ok_or_else(lost)?;
        std::thread::sleep(self.pace.left(Instant::now()));
        let mut talk = || {
            self.message.begin(ask as u8, ask.most())?;
            parts.iter().for_each(|part| self.message.add(part));
            self.message.send(&mut line)?;
            let done = Said::Done as u8;
            self.message.receive(&mut line, |said| Some(if said == done { most } else { MOST_DATA }))
        };
        let said = talk().map_err(|_| lost())?;
        self.line = Some(line);
        let sent: usize = parts.iter().map(|part| part.len()).sum();
        self.pace.count(sent + self.message.body().len(), Instant::now());
        if said == Said::Done as u8 { Ok(self.message.body()) } else { Err(Said::error(said, self.message.body())) }
    }
    /// The same if the answer is a single number.
    fn ask_number(&mut self, ask: Ask, body: &[u8]) -> Result<u64> {
        let answer = self.ask(ask, &[body], 8)?.try_into().map(u64::from_le_bytes);
        answer.map_err(|_| self.give_up())
    }
    /// The server has said something that makes no sense, so nothing else that it says does.
    fn give_up(&mut self) -> Error {
        self.line = None;
        lost()
    }
    /// Proves to the server that somebody has typed its code here, and finds out whether it knows the code as well. `pc`, `server`: both certificates, as this side sees them. `name`: what the PC is called there.
    pub fn pair(&mut self, code: &Code, name: &str, pc: &Fingerprint, server: &Fingerprint) -> Result {
        if name.len() > MOST_NAME {
            return Err(Error::new(
                Errc::InvalidArgument,
                "The name of this PC is too long for the backup server.",
                "",
            ));
        }
        self.prove(Ask::Pair, name, code, pc, server)
    }
    /// The same for somebody who only wants to read the backups of a PC that is gone. He has no name, as nothing is made for him.
    pub fn visit(&mut self, code: &Code, pc: &Fingerprint, server: &Fingerprint) -> Result {
        self.prove(Ask::Visit, "", code, pc, server)
    }
    fn prove(&mut self, ask: Ask, name: &str, code: &Code, pc: &Fingerprint, server: &Fingerprint) -> Result {
        let [ours, theirs] = proofs(code, pc, server).map_err(|e| e.into_error(Path::new("")))?;
        let said = self.ask(ask, &[&ours, name.as_bytes()], PROOF)?;
        if is_same(said, &theirs) {
            return Ok(());
        }
        let detail = "This backup server doesn't know its own code, so somebody may be pretending to be yours. This PC won't use it.";
        Err(Error::new(Errc::AccessDenied, detail, ""))
    }
    /// All archives that the server has of this PC.
    pub fn list(&mut self) -> Result<Vec<Backup>> {
        let mut all = Vec::new();
        let mut rest = self.ask(Ask::List, &[], MOST_DATA)?;
        while let Some((size, more)) = rest.split_first_chunk() {
            let taken = more.split_first().and_then(|(n, more)| more.split_at_checked((*n).into()));
            let Some((name, more)) = taken else { break };
            all.push(Backup { name: String::from_utf8_lossy(name).into_owned(), size: u64::from_le_bytes(*size) });
            rest = more;
        }
        if rest.is_empty() { Ok(all) } else { Err(self.give_up()) }
    }
    /// How much room there is for this PC, and which old versions the server keeps.
    pub fn about(&mut self) -> Result<About> {
        let said = self.ask(Ask::About, &[], 28)?.try_into().ok().map(|said: &[u8; 28]| {
            let (free, keep) = said.split_first_chunk().expect("there are more");
            let [last, days, weeks, months, years] = core::array::from_fn(|i| {
                u32::from_le_bytes([keep[4 * i], keep[4 * i + 1], keep[4 * i + 2], keep[4 * i + 3]])
            });
            About { free: u64::from_le_bytes(*free), keep: Keep { last, days, weeks, months, years } }
        });
        said.ok_or_else(|| self.give_up())
    }
    /// An archive to be read.
    pub fn open(self, name: &str) -> Result<Far> {
        self.go_to(Ask::Open, name)
    }
    /// One that gets another version. `Errc::NotFound` if the server doesn't have it, or not any more. Nobody else can add to it as long as this is there.
    pub fn begin(self, name: &str) -> Result<Far> {
        self.go_to(Ask::Begin, name)
    }
    /// The same for a backup that is made for the first time. `Errc::AlreadyExists` if the server has one with this name.
    pub fn begin_new(self, name: &str) -> Result<Far> {
        self.go_to(Ask::New, name)
    }
    fn go_to(mut self, ask: Ask, name: &str) -> Result<Far> {
        if name.len() > MOST_NAME {
            return Err(Error::new(Errc::InvalidArgument, "This name is too long for a backup.", ""));
        }
        let size = self.ask_number(ask, name.as_bytes())?;
        Ok(Far { link: Mutex::new(self), name: name.into(), end: size.into(), size: size.into() })
    }
}

/// An archive on the server, for `furl_engine::mount`. It takes a connection of its own.
///
/// What the engine writes to an archive becomes what the server allows. Data behind the end is added. A page is a request to let all of that count, and the answer only comes when everything is on the disk over there. There is nothing else that
/// the engine wants to write to an archive that the server has begun, and if it did, that would fail.
pub struct Far {
    link: Mutex<Link>,
    name: String,
    /// Where everything ends that counts ...
    end: AtomicU64,
    /// ... and with what was added since then.
    size: AtomicU64,
}
impl Far {
    fn note(&self, end: u64) {
        self.end.store(end, Ordering::Release);
        self.size.store(end, Ordering::Release);
    }
}
impl MadeUp for Far {
    fn size(&self) -> u64 {
        self.size.load(Ordering::Acquire)
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let mut done = 0;
        for part in to.chunks_mut(MOST_DATA) {
            let (place, size) = ((offset + done as u64).to_le_bytes(), (part.len() as u32).to_le_bytes());
            let mut link = lock(&self.link);
            let there = link.ask(Ask::Read, &[&place, &size], part.len())?;
            part[..there.len()].copy_from_slice(there);
            done += there.len();
            if there.len() < part.len() {
                break;
            }
        }
        Ok(done)
    }
    /// The server lets nobody move anything as long as somebody reads it, and what counts never changes.
    fn is_still(&self) -> bool {
        true
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        // one thing after the other, or the parts of two would get mixed up
        let mut link = lock(&self.link);
        if offset < FIRST_DATA {
            let is_page = from.len() == PAGE && [PAGE as u64, 2 * PAGE as u64].contains(&offset);
            if !is_page {
                return Err(Error::new(
                    Errc::Unsupported,
                    "Only the backup server can write the start of this archive.",
                    "",
                ));
            }
            self.note(link.ask_number(Ask::Commit, from)?);
            return Ok(());
        }
        let mut place = offset;
        for part in from.chunks(MOST_DATA) {
            link.ask(Ask::Add, &[&place.to_le_bytes(), part], 0)?;
            place += part.len() as u64;
            self.size.store(place, Ordering::Release);
        }
        Ok(())
    }
    /// Nothing has to be done for that: the server does it before a page counts and once more after that, whether somebody asks for it or not. And if it goes down in between, so does the connection, and nobody can send a page any more.
    fn flush(&self) -> Result {
        Ok(())
    }
    /// The server alone makes an archive smaller. But whoever has added something and does not need it can begin anew.
    fn set_size(&self, size: u64) -> Result {
        if size != self.end.load(Ordering::Acquire) {
            return Err(Error::new(Errc::Unsupported, "Only the backup server can make this archive smaller.", ""));
        }
        self.note(lock(&self.link).ask_number(Ask::Begin, self.name.as_bytes())?);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_faster_than_that() {
        let (start, second) = (Instant::now(), Duration::from_secs(1));
        let mut pace = Pace::default();
        pace.count(usize::MAX, start);
        assert!(pace.left(start).is_zero(), "without a limit nobody waits");
        pace.most = 1000;
        pace.count(500, start);
        pace.count(1500, start);
        assert_eq!(pace.left(start), 2 * second);
        assert_eq!(pace.left(start + second), second);
        // an hour in which nothing was sent counts for nothing
        let later = start + 3600 * second;
        assert!(pace.left(later).is_zero());
        pace.count(3000, later);
        assert_eq!(pace.left(later), 3 * second);
    }
}
