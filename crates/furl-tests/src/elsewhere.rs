//! Archives that lie on another PC. A file on the disk plays the one over there, and whatever is asked of it goes through a `Line`, which counts all requests, lets them take their time, and breaks when it is told to.
//!
//! `tests/elsewhere.rs` has all tests of `versions.rs` run on such archives.
use std::env::var;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use furl_engine::archive::container::{HEADER_SIZE, SIGNATURE};
use furl_engine::archive::io::{Around, File, How};
use furl_engine::*;

use crate::{Rng, save, server};

/// What is asked of the other PC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Request {
    /// Where, and how much.
    Read(u64, usize),
    Write(u64, usize),
    Flush,
    Cut(u64),
}
/// How far a request still gets when the line breaks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gets {
    /// It never arrives.
    Nowhere,
    /// Half of what is to be written arrives.
    Halfway,
    /// All that was wanted has been done, but nobody hears of it.
    There,
}
/// What people are told then.
pub const DEAD: &str = "The connection to the other PC was lost.";

type Act = Box<dyn Fn(&File) + Send + Sync>;
pub struct Line {
    file: File,
    /// At which request it breaks, how far that one gets, and whether it works again afterwards.
    breaks: Option<(usize, Gets, bool)>,
    /// What happens to the file over there just before a request.
    meanwhile: Option<(usize, Act)>,
    is_slow: bool,
    asked: Mutex<Vec<Request>>,
}
impl Line {
    pub fn to(file: File) -> Self {
        Self { file, breaks: None, meanwhile: None, is_slow: false, asked: Mutex::default() }
    }
    pub fn breaks(self, at: usize, gets: Gets, works_again: bool) -> Self {
        Self { breaks: Some((at, gets, works_again)), ..self }
    }
    pub fn meanwhile(self, at: usize, act: impl Fn(&File) + Send + Sync + 'static) -> Self {
        Self { meanwhile: Some((at, Box::new(act))), ..self }
    }
    pub fn slow(self) -> Self {
        Self { is_slow: true, ..self }
    }
    /// So far, in this order.
    pub fn asked(&self) -> Vec<Request> {
        self.asked.lock().unwrap().clone()
    }
    /// For `pretend_elsewhere`: every archive that keeps versions, and an empty file that is to become one, see `snapshot`.
    fn around(file: File, _: How) -> Result<std::result::Result<Arc<dyn MadeUp>, File>> {
        let mut head = [0; HEADER_SIZE];
        let is_one = match file.read_at(0, &mut head) {
            Ok(0) => file.path().extension().is_some_and(|x| x == "furl"),
            Ok(HEADER_SIZE) => head.starts_with(&SIGNATURE) && head[8] & 2 != 0,
            _ => false,
        };
        // nobody may change it from here on, which only this file can see to
        Ok(if is_one && file.held() { Ok(Arc::new(Self::to(file).slow())) } else { Err(file) })
    }
    fn ask<R>(&self, request: Request, act: impl FnOnce(bool) -> Result<R>) -> Result<R> {
        let n = {
            let mut asked = self.asked.lock().unwrap();
            asked.push(request);
            asked.len() - 1
        };
        if let Some((_, act)) = self.meanwhile.as_ref().filter(|x| x.0 == n) {
            act(&self.file);
        }
        if self.is_slow {
            static COUNT: AtomicU64 = AtomicU64::new(0);
            let mut rng = Rng::from(COUNT.fetch_add(1, Relaxed));
            if rng.one_in(4) {
                std::thread::sleep(Duration::from_micros(rng.below(500) as u64));
            }
        }
        let dead = Err(Error::new(Errc::Io, DEAD, ""));
        match self.breaks {
            Some((at, gets, _)) if n == at => {
                match gets {
                    Gets::Nowhere => {}
                    Gets::Halfway => _ = act(true),
                    Gets::There => _ = act(false),
                }
                dead
            }
            Some((at, _, false)) if n > at => dead,
            _ => act(false),
        }
    }
}
impl MadeUp for Line {
    fn size(&self) -> u64 {
        self.file.size().unwrap()
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        self.ask(Request::Read(offset, to.len()), |_| self.file.read_at(offset, to))
    }
    fn is_still(&self) -> bool {
        true
    }
    fn write_at(&self, offset: u64, from: &[u8]) -> Result {
        self.ask(Request::Write(offset, from.len()), |half| {
            self.file.write_at(offset, if half { &from[..from.len() / 2] } else { from })
        })
    }
    fn flush(&self) -> Result {
        self.ask(Request::Flush, |_| self.file.flush())
    }
    fn set_size(&self, size: u64) -> Result {
        self.ask(Request::Cut(size), |_| self.file.set_size(size))
    }
}

static EVERYWHERE: AtomicBool = AtomicBool::new(false);
/// Whether a backup server has them.
static IS_SERVED: AtomicBool = AtomicBool::new(false);
/// Whether all archives with versions lie elsewhere at the moment.
pub fn is_everywhere() -> bool {
    EVERYWHERE.load(Relaxed)
}
fn everywhere(around: Option<Around>) {
    EVERYWHERE.store(around.is_some(), Relaxed);
    archive::io::pretend_elsewhere(around);
}
/// Before anything else, see `start`. In `elsewhere.rs` that goes for the whole program, and in `served.rs` a backup server has all of these archives.
pub(crate) fn begin() {
    let program = std::env::current_exe().unwrap_or_default();
    let is_called = |name: &str| program.file_stem().is_some_and(|x| x.to_string_lossy().starts_with(name));
    if var("FURL_ELSEWHERE").is_ok() || is_called("elsewhere") {
        everywhere(Some(Line::around));
    } else if var("FURL_SERVED").is_ok() || is_called("served") {
        everywhere(Some(server::around));
        IS_SERVED.store(true, Relaxed);
    }
}
/// The same for as long as this is there.
pub struct Everywhere;
impl Everywhere {
    pub fn if_(really: bool) -> Self {
        everywhere(really.then_some(Line::around));
        Self
    }
    /// On a backup server.
    pub fn served(really: bool) -> Self {
        everywhere(really.then_some(server::around));
        IS_SERVED.store(really, Relaxed);
        Self
    }
}
impl Drop for Everywhere {
    fn drop(&mut self) {
        everywhere(None);
        IS_SERVED.store(false, Relaxed);
    }
}
/// Like the one of the engine. If archives lie elsewhere, there is an empty file before anybody adds a version, as the other PC makes one.
pub fn snapshot(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn>, stop: &StopToken,
) -> Result<Stats> {
    let is_one = archive.extension().is_some_and(|x| x == "furl") && archive.parent().is_some_and(Path::is_dir);
    // a server does not take any with a password
    let is_taken = !IS_SERVED.load(Relaxed) || options.password.is_empty();
    if is_everywhere() && is_one && is_taken && !archive.exists() && !inputs.is_empty() {
        save(archive, b"");
    }
    furl_engine::snapshot(archive, inputs, options, progress, stop)
}

/// A path that leads to a file on the other PC, as long as this is there.
pub struct Mounted {
    pub path: PathBuf,
    pub line: Arc<Line>,
}
impl Mounted {
    pub fn new(path: &Path, line: Line) -> Self {
        let line = Arc::new(line);
        mount(path, line.clone());
        Self { path: path.to_path_buf(), line }
    }
    /// `there`: the file over there. This is for whoever adds something to it.
    pub fn to_change(path: &Path, there: &Path, with: impl FnOnce(Line) -> Line) -> Self {
        let file = File::open_to_change(there, false).unwrap_or_else(|e| panic!("{}: {e}", there.display()));
        Self::new(path, with(Line::to(file)))
    }
}
impl Drop for Mounted {
    fn drop(&mut self) {
        unmount(&self.path);
    }
}
