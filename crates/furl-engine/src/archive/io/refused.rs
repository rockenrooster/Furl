//! Places of a file that its disk refuses to read.
//!
//! A disk with bad sectors still has everything else. What it refuses becomes bytes that mean nothing here, and whoever reads an archive finds out by its checksums what
//! that costs, as with any other damage. But a drive that has gone refuses everything, and then it makes no sense to go on.
//!
//! Every refusal can take seconds, as a disk tries again and again. So nobody asks for the same place twice, nor looks closer than is of use to anybody,
//! and if a disk has refused everything for a minute, some megabytes are passed over. Between two bad places there can be other files, so what lies there is read as well, until refusals there have taken a minute in total.
use core::ops::Range;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::elsewhere::ask_for;
use super::{File, is_refusal};
use crate::base::heap::{self, Roomy};
use crate::base::pool::lock;
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

/// Where a stretch is refused, it is read again in such steps, and one that is refused in these. Disks have sectors of 512 bytes or 4 KB.
const STEP: usize = 64 << 10;
const FINE: usize = 4 << 10;
/// In place of what is refused. Zeros would be the end of a TAR archive, or a page that nobody has written.
pub const NOTHING: u8 = 0xff;
/// So much is passed over at first when it has taken too long, and twice as much every time that this did not help.
const LEAP: u64 = 16 << 20;
/// So many refusals in a row, and somebody looks whether the drive is still there.
const MANY: u32 = 8;
/// So long without anything that could be read, and somebody passes over what comes next.
const PATIENCE: Duration = Duration::from_secs(60);

/// What is known of a file.
#[derive(Default)]
pub struct Refused {
    /// In order, and apart from each other.
    places: Mutex<Vec<Range<u64>>>,
    any: AtomicBool,
    /// What somebody has read, in the same way. Whoever needs both locks takes this one first.
    known: Mutex<Vec<Range<u64>>>,
    /// How often the places have changed.
    changes: AtomicU32,
    /// Since when it has refused everything, and how much is passed over next.
    now: Mutex<Option<(Instant, u64)>>,
    waits: AtomicBool,
    /// How long it has taken to refuse places between two others, in microseconds.
    between: AtomicU64,
    /// How often it has refused since it has read something.
    in_a_row: AtomicU32,
    /// It does not read anything any more, and what it has said.
    gone: OnceLock<Error>,
    /// The place that it has read last, and one more. 0: none so far.
    good: AtomicU64,
    /// Nothing is made of it: whoever reads hears what the disk says.
    strict: bool,
    /// Whether many threads read the file at the same time, see `File::read()`.
    together: bool,
}
const NOTHING_WAS_CHANGED: &str =
    "The disk can't read part of this archive, so nothing was changed. Copy important files to another disk first.";
/// What whoever wants to change an archive hears instead of what the disk says.
pub fn cannot_be_changed(archive: &Path) -> Error {
    Error::new(Errc::Unsupported, NOTHING_WAS_CHANGED, archive)
}
pub fn nothing_was_changed(why: impl Into<Fault>) -> Fault {
    match why.into() {
        Fault::Error(e) if is_refusal(e.os_code) => cannot_be_changed(&e.path).into(),
        fault => fault,
    }
}
/// Whether an error comes from a place that the disk cannot read, in whatever words.
pub fn is_about_refused(e: &Error) -> bool {
    is_refusal(e.os_code) || e.detail == NOTHING_WAS_CHANGED
}
enum Got {
    Read(usize),
    Refused,
    /// That has gone on for too long.
    Enough(u64),
}
impl Refused {
    /// For Furl's own archives, which many threads read at the same time.
    pub fn together() -> Self {
        Self { together: true, ..Self::default() }
    }
    /// The same for whoever changes one. Then the first refusal is the end.
    pub fn strict() -> Self {
        Self { strict: true, ..Self::together() }
    }
    /// Somebody has asked by himself, and `e` is what the disk has said. If this is strict, that is the end.
    pub fn note(&self, part: Range<u64>, e: Error) -> Res {
        if self.strict {
            return Err(nothing_was_changed(e));
        }
        self.add(part);
        Ok(())
    }
    /// Somebody has read there by himself.
    pub fn has_read(&self, at: u64) {
        self.good.store(at + 1, Ordering::Relaxed);
        self.in_a_row.store(0, Ordering::Relaxed);
    }
    /// Whether the disk has refused anything so far.
    pub fn any(&self) -> bool {
        self.any.load(Ordering::Relaxed)
    }
    fn touches(&self, part: &Range<u64>) -> bool {
        self.first_in(part).is_some()
    }
    /// The first byte of a stretch that has been refused.
    pub fn first_in(&self, part: &Range<u64>) -> Option<u64> {
        if !self.any() {
            return None;
        }
        let all = lock(&self.places);
        let next = all.get(all.partition_point(|x| x.end <= part.start))?;
        (next.start < part.end).then_some(next.start.max(part.start))
    }
    /// As long as this is the same, a stretch that is read again has the same contents as before.
    pub fn changes(&self) -> u32 {
        self.changes.load(Ordering::Acquire)
    }
    fn add(&self, part: Range<u64>) {
        let mut all = lock(&self.places);
        let next = all.get(all.partition_point(|x| x.end < part.end));
        if next.is_none_or(|x| part.start < x.start) {
            join(&mut all, part);
            self.any.store(true, Ordering::Relaxed);
            self.changes.fetch_add(1, Ordering::Release);
        }
    }
    /// This can be read.
    fn knows(&self, part: Range<u64>) {
        let mut known = lock(&self.known);
        join(&mut known, part.clone());
        // somebody else can have passed over it meanwhile
        if self.touches(&part) {
            leave_out(&mut lock(&self.places), &part);
            self.changes.fetch_add(1, Ordering::Release);
        }
    }
    /// What somebody has read already of this.
    fn known_in(&self, part: Range<u64>) -> Vec<Range<u64>> {
        let known = lock(&self.known);
        let there = known[known.partition_point(|x| x.end <= part.start)..].iter().take_while(|x| x.start < part.end);
        heap::gather(there.map(|x| x.start.max(part.start)..x.end.min(part.end)))
    }
    /// Nobody looks at this any more, but for what somebody has read already. Otherwise the same place would have other contents all of a sudden.
    fn pass_over(&self, part: Range<u64>) {
        let known = lock(&self.known);
        let mut at = part.start;
        for x in known[known.partition_point(|x| x.end <= at)..].iter().take_while(|x| x.start < part.end) {
            if at < x.start {
                self.add(at..x.start);
            }
            at = x.end;
        }
        if at < part.end {
            self.add(at..part.end);
        }
    }

    /// Reads like `File::read()`, but what the disk refuses becomes `NOTHING`. An error if it has gone, or if that is something else. `whole`: a part of it is of no use to anybody, so nobody looks for one.
    pub fn read(&self, file: &File, at: u64, to: &mut [u8], whole: bool, stop: &StopToken) -> Res<usize> {
        if self.strict {
            // sheets, which nobody ever changes
            return file.read_lasting(at, to).map_err(nothing_was_changed);
        }
        if !self.touches(&(at..at + to.len() as u64))
            && let Some(n) = self.request(file, at, to, false, stop)?
        {
            return Ok(n);
        }
        // Whoever asks for more than there is has to hear where the file ends, also if something in front of that is refused.
        let there = file.size().map_or(to.len() as u64, |size| size.saturating_sub(at).min(to.len() as u64));
        let to = &mut to[..there as usize];
        if whole {
            self.add(at..at + there);
            to.fill(NOTHING);
            return Ok(to.len());
        }
        self.pick(file, at, to, STEP, false, stop)
    }
    /// Reads from the front and then from the back, up to the first step that is refused, and then what lies between these. `between`: this is such a place itself.
    fn pick(&self, file: &File, at: u64, to: &mut [u8], step: usize, between: bool, stop: &StopToken) -> Res<usize> {
        let end = at + to.len() as u64;
        // they begin at multiples, as sectors do
        let borders = |x: u64| (x / step as u64 * step as u64).max(at)..((x / step as u64 + 1) * step as u64).min(end);
        let one = |part: &Range<u64>, to: &mut [u8], between: bool| -> Res<Option<usize>> {
            let to = &mut to[(part.start - at) as usize..(part.end - at) as usize];
            if !self.touches(part)
                && let Some(n) = self.request(file, part.start, to, between, stop)?
            {
                return Ok(Some(n));
            }
            if step == FINE {
                // also what lies beside a place that is known already: whoever asks later has to hear of everything that nobody has read
                self.add(part.clone());
                to.fill(NOTHING);
            } else {
                let n = self.pick(file, part.start, to, FINE, between, stop)?;
                if n < to.len() {
                    return Ok(Some(n)); // the file ends in there
                }
            }
            Ok(None)
        };
        let mut front = at;
        while front < end {
            let part = borders(front);
            let n = (part.end - part.start) as usize;
            front = part.end;
            match one(&part, to, between)? {
                // the file ends here
                Some(got) if got < n => return Ok((part.start - at) as usize + got),
                Some(_) => {}
                None => break,
            }
        }
        // where the file ends, if somebody has made it shorter meanwhile
        let mut there = to.len();
        let mut end_at = |part: &Range<u64>, got: Option<usize>| {
            if let Some(got) = got.filter(|got| (*got as u64) < part.end - part.start) {
                there = there.min((part.start - at) as usize + got);
            }
            got.is_some()
        };
        let mut back = end;
        while back > front {
            let part = borders(back - 1);
            back = part.start.max(front);
            let part = back..part.end;
            if !end_at(&part, one(&part, to, between)?) {
                break;
            }
        }
        while front < back && self.between.load(Ordering::Relaxed) < PATIENCE.as_micros() as u64 {
            let part = front..borders(front).end.min(back);
            front = part.end;
            end_at(&part, one(&part, to, true)?);
        }
        if front < back {
            self.pass_over(front..back);
            to[(front - at) as usize..(back - at) as usize].fill(NOTHING);
            // but for what somebody has read already: that is still there, now and later
            for part in self.known_in(front..back) {
                let to = &mut to[(part.start - at) as usize..(part.end - at) as usize];
                if self.request(file, part.start, to, true, stop)? != Some(to.len()) {
                    to.fill(NOTHING);
                    self.add(part);
                }
            }
        }
        Ok(there)
    }

    /// None if the disk refuses that. If it has done so for too long, what comes next is passed over, but only from a place on that is refused itself: a large request can begin long before the first bad sector.
    fn request(&self, file: &File, at: u64, to: &mut [u8], between: bool, stop: &StopToken) -> Res<Option<usize>> {
        let leap = match self.ask(file, at, to, between, stop)? {
            Got::Read(n) => return Ok(Some(n)),
            Got::Refused => return Ok(None),
            Got::Enough(leap) => leap,
        };
        let sector = FINE - (at % FINE as u64) as usize;
        if to.len() <= sector || !matches!(self.ask(file, at, &mut to[..sector], false, stop)?, Got::Read(_)) {
            self.pass_over(at..at + leap);
        }
        Ok(None)
    }
    /// `between`: see `pick`.
    fn ask(&self, file: &File, at: u64, to: &mut [u8], between: bool, stop: &StopToken) -> Res<Got> {
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        if let Some(e) = self.gone.get() {
            return Err(e.clone().into());
        }
        let began = clock(file);
        let mut read = || file.read(at, to, self.together);
        match if file.is_made_up() { ask_for(stop, read) } else { read() } {
            Err(_) if stop.cancelled() => Err(Fault::Cancelled),
            Ok(n) => {
                self.has_read(at);
                if n != 0 {
                    self.knows(at..at + n as u64);
                }
                if self.waits.swap(false, Ordering::Relaxed) {
                    *lock(&self.now) = None;
                }
                Ok(Got::Read(n))
            }
            Err(e)
                if is_refusal(e.os_code)
                    && self.in_a_row.fetch_add(1, Ordering::Relaxed) % MANY == MANY - 1
                    && !self.answers(file, at..at + to.len() as u64) =>
            {
                // It has gone, and refuses everything at once. In a minute all of the archive would pass for damaged.
                Err(self.gone.get_or_init(|| e).clone().into())
            }
            Err(e) if is_refusal(e.os_code) && between => {
                // The ends of such a place are known, so nothing is passed over. Nor does the time that it takes say anything about what lies behind it.
                let took = clock(file).saturating_duration_since(began);
                self.between.fetch_add(took.as_micros() as u64, Ordering::Relaxed);
                if let Some((since, _)) = &mut *lock(&self.now) {
                    *since += took;
                }
                Ok(Got::Refused)
            }
            Err(e) if is_refusal(e.os_code) => self.refusal(file, at..at + to.len() as u64, e),
            Err(e) => Err(e.into()),
        }
    }
    fn refusal(&self, file: &File, part: Range<u64>, e: Error) -> Res<Got> {
        let time = clock(file);
        let mut now = lock(&self.now);
        let (is_first, leap) = match &mut *now {
            None => {
                *now = Some((time, LEAP));
                self.waits.store(true, Ordering::Relaxed);
                (true, 0)
            }
            Some((since, leap)) if time.saturating_duration_since(*since) >= PATIENCE => {
                let this = *leap;
                (*since, *leap) = (time, 2 * this);
                (false, this)
            }
            Some(_) => return Ok(Got::Refused),
        };
        drop(now);
        // Is that a bad place, or has the drive gone? Whoever can read another place knows. Others have gone on meanwhile, and take it for damage, so the next one who asks has to hear it as well.
        if !self.answers(file, part) {
            return Err(self.gone.get_or_init(|| e).clone().into());
        }
        Ok(if is_first { Got::Refused } else { Got::Enough(leap) })
    }
    /// Whether the disk reads another place of the file, and not only what is in the memory of the PC. First of all where it could do so before: there may be hardly any other place left.
    fn answers(&self, file: &File, part: Range<u64>) -> bool {
        let good = self.good.load(Ordering::Relaxed).checked_sub(1).map(|at| at / FINE as u64 * FINE as u64);
        if good.is_some_and(|at| file.answers_at(at)) {
            return true;
        }
        let size = file.size().unwrap_or(0);
        let places = [0, 4, 8, 2, 6, 1, 3, 5, 7].map(|eighth| (size / 8 * eighth).min(size.saturating_sub(1)));
        let places = places.map(|at| at / FINE as u64 * FINE as u64);
        let known = |at: &u64| self.touches(&(*at..*at + FINE as u64));
        // What has been refused just now can be nearly all of the file, and a single place in it is bad. So that comes last, but it does come.
        let is_apart = |at: &u64| at + FINE as u64 <= part.start || *at >= part.end;
        let (apart, within): (Vec<u64>, Vec<u64>) = places.into_iter().filter(|at| !known(at)).partition(is_apart);
        apart.into_iter().chain(within).any(|at| file.answers_at(at))
    }
}

/// Adds a stretch to others that are in order, and apart from each other.
fn join(all: &mut Vec<Range<u64>>, part: Range<u64>) {
    let first = all.partition_point(|x| x.end < part.start);
    let last = all.partition_point(|x| x.start <= part.end);
    let mut whole = part;
    for x in &all[first..last] {
        whole = whole.start.min(x.start)..whole.end.max(x.end);
    }
    all.make_room(1);
    all.splice(first..last, [whole]);
}
/// Takes it out of them.
fn leave_out(all: &mut Vec<Range<u64>>, part: &Range<u64>) {
    let first = all.partition_point(|x| x.end <= part.start);
    let last = all.partition_point(|x| x.start < part.end);
    if first < last {
        let rest = [all[first].start..part.start, part.end..all[last - 1].end];
        all.make_room(1);
        all.splice(first..last, rest.into_iter().filter(|x| x.start < x.end));
    }
}

// ---- for tests

/// A disk that does not read everything.
#[derive(Clone, Default, Debug)]
pub struct BadDisk {
    /// The one that has this file.
    pub file: PathBuf,
    pub places: Vec<Range<u64>>,
    /// After so many requests this place is bad as well.
    pub later: Option<(usize, Range<u64>)>,
    /// What it says, as the system counts that.
    pub code: u32,
    /// How long each refusal takes, by the clock of this disk: nobody really waits.
    pub takes: Duration,
    /// After so many of them it is gone.
    pub lasts: Option<usize>,
    /// From one request to another one, whatever they are for, it is away, and there again afterwards.
    pub away: Range<usize>,
    /// How many there have been.
    pub asked: usize,
    /// After so many refusals somebody cancels this.
    pub cancels: Option<(usize, StopToken)>,
    /// What it has refused so far.
    pub refused: Vec<Range<u64>>,
}
static BAD_DISKS: Mutex<Vec<BadDisk>> = Mutex::new(Vec::new());
static HAS_BAD_DISKS: AtomicBool = AtomicBool::new(false);
/// From now on this file lies on such a disk.
pub fn pretend_bad(disk: BadDisk) {
    let mut all = lock(&BAD_DISKS);
    all.retain(|x| x.file != disk.file);
    all.push(disk);
    HAS_BAD_DISKS.store(true, Ordering::Relaxed);
}
/// The disk is good again. Returns what it was.
pub fn repair(file: &Path) -> Option<BadDisk> {
    let mut all = lock(&BAD_DISKS);
    let i = all.iter().position(|x| x.file == file)?;
    Some(all.swap_remove(i))
}
/// What a pretended disk says to somebody who wants to read there. Nothing if it can.
pub(super) fn refuses(file: &Path, at: u64, n: usize) -> Option<u32> {
    if !HAS_BAD_DISKS.load(Ordering::Relaxed) {
        return None;
    }
    let part = at..at + n as u64;
    let mut all = lock(&BAD_DISKS);
    let disk = all.iter_mut().find(|x| x.file == file)?;
    let is_gone = disk.lasts.is_some_and(|n| disk.refused.len() >= n) || disk.away.contains(&disk.asked);
    disk.asked += 1;
    let later = disk.later.iter().filter(|x| disk.asked > x.0).map(|x| &x.1);
    if !is_gone && !disk.places.iter().chain(later).any(|x| x.start < part.end && part.start < x.end) {
        return None;
    }
    disk.refused.push(part);
    if let Some((after, stop)) = &disk.cancels
        && disk.refused.len() >= *after
    {
        stop.stop();
    }
    Some(disk.code)
}
/// What time it is for whoever measures how long the disk of a file takes. One that is pretended has a clock of its own, which only goes on when it refuses something: what else this PC has to do meanwhile says nothing about the disk.
fn clock(file: &File) -> Instant {
    static BEGIN: OnceLock<Instant> = OnceLock::new();
    if HAS_BAD_DISKS.load(Ordering::Relaxed)
        && let Some(disk) = lock(&BAD_DISKS).iter().find(|x| x.file == file.path())
    {
        return *BEGIN.get_or_init(Instant::now) + disk.takes * disk.refused.len() as u32;
    }
    Instant::now()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real disk takes as long as it takes, and a pretended one as long as it says.
    #[test]
    fn clocks_of_disks() {
        let path = std::env::temp_dir().join(format!("furl-clocks-{}", std::process::id()));
        std::fs::write(&path, [1u8; 100]).unwrap();
        let (file, some) = (File::open(&path).unwrap(), Duration::from_millis(5));
        let passes = |f: &dyn Fn()| {
            let before = clock(&file);
            f();
            clock(&file) - before
        };
        assert!(passes(&|| std::thread::sleep(some)) >= some, "it stands still");
        let (code, takes, bad) = (if cfg!(windows) { 23 } else { 5 }, Duration::from_secs(40), 50..60);
        pretend_bad(BadDisk { file: path.clone(), places: Vec::from([bad]), code, takes, ..Default::default() });
        let read = |at| file.read(at, &mut [0; 10], false).is_ok();
        assert_eq!(passes(&|| std::thread::sleep(some)), Duration::ZERO);
        assert_eq!(passes(&|| assert!(read(0) && !read(50) && !read(55) && read(60))), 2 * takes);
        repair(&path);
        assert!(passes(&|| std::thread::sleep(some)) >= some, "it stands still");
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
    /// If nothing at all could be read for a minute, 16 MB are passed over, and twice as much after the next one. But as long as somebody else still reads something, nobody does that.
    #[test]
    fn a_minute_without_anything() {
        const MB: u64 = 1 << 20;
        let path = std::env::temp_dir().join(format!("furl-minute-{}", std::process::id()));
        std::fs::File::create(&path).unwrap().set_len(100 * MB).unwrap();
        let (code, stop, takes) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new(), Duration::from_secs(12));
        let (sector, bad) = (|at: u64| at..at + FINE as u64, 4 * MB..90 * MB);
        for others_read in [false, true] {
            let places = Vec::from([bad.clone()]);
            pretend_bad(BadDisk { file: path.clone(), places, code, takes, ..Default::default() });
            let (file, r, mut some) = (File::open(&path).unwrap(), Refused::default(), [0; FINE]);
            let mut read = |at: u64| r.read(&file, at, &mut some, true, &stop).is_ok_and(|n| n == FINE);
            for at in (4..90).map(|n| n * MB) {
                assert!(read(at) && (!others_read || read(at % (3 * MB) + 91 * MB)), "{at}");
            }
            let asked: Vec<u64> = repair(&path).unwrap().refused.iter().map(|x| x.start / MB).collect();
            let known = Vec::from_iter(lock(&r.places).iter().cloned());
            if others_read {
                assert!(asked.iter().copied().eq(4..90), "{asked:?}");
                assert!(known.iter().cloned().eq((4..90).map(|n| sector(n * MB))), "{known:?}");
            } else {
                // the first one, and five more take a minute
                assert!(asked.iter().copied().eq((4..10).chain(25..30).chain(61..66)), "{asked:?}");
                let sectors = |n: Range<u64>| n.map(|n| sector(n * MB));
                // what is refused right behind such a stretch belongs to it
                let (first, second) = (9 * MB..sector(25 * MB).end, 29 * MB..sector(61 * MB).end);
                let want = sectors(4..9).chain([first]).chain(sectors(26..29)).chain([second]);
                let want = want.chain(sectors(62..65)).chain(core::iter::once(65 * MB..129 * MB));
                assert!(known.iter().cloned().eq(want), "{known:?}");
            }
        }
        std::fs::remove_file(&path).unwrap();
    }
    /// Whatever has been filled up is known afterwards, also if somebody has begun in the middle of a sector before.
    #[test]
    fn all_that_was_not_read_is_known() {
        let path = std::env::temp_dir().join(format!("furl-refused-{}", std::process::id()));
        std::fs::write(&path, vec![1; 100_000]).unwrap();
        let (code, sector) = (if cfg!(windows) { 23 } else { 5 }, 28_672..32_768);
        pretend_bad(BadDisk { file: path.clone(), places: Vec::from([sector.clone()]), code, ..Default::default() });
        let (file, r, stop) = (File::open(&path).unwrap(), Refused::default(), StopToken::new());
        for from in [31_546, 0, 30_000, 28_000, 99_000] {
            let mut all = vec![0; 100_000 - from];
            assert_eq!(r.read(&file, from as u64, &mut all, false, &stop).ok(), Some(all.len()));
            for (at, x) in (from..).zip(&all) {
                let is_known = r.touches(&(at as u64..at as u64 + 1));
                assert_eq!(*x, if is_known { NOTHING } else { 1 }, "from {from}: {at}");
            }
        }
        repair(&path);
        drop(file);
        std::fs::remove_file(&path).unwrap();
        assert!(lock(&r.places).iter().eq([&sector]));
    }
    /// Many ask for as much as they have room for, and go by the answer. So bytes behind the end of the file must not count as read, wherever the bad place lies.
    #[test]
    fn where_the_file_ends() {
        let path = std::env::temp_dir().join(format!("furl-ends-{}", std::process::id()));
        std::fs::write(&path, vec![1; 100_000]).unwrap();
        let (code, stop) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new());
        for bad in [81_920..86_016, 90_112..94_208, 98_304..102_400] {
            let disk = BadDisk { file: path.clone(), places: Vec::from([bad.clone()]), code, ..Default::default() };
            pretend_bad(disk);
            let file = File::open(&path).unwrap();
            for whole in [false, true] {
                let r = Refused::default();
                for (at, there) in [(80_000, 20_000), (99_000, 1000), (100_000, 0), (200_000, 0)] {
                    let mut all = vec![7; 200_000];
                    assert_eq!(r.read(&file, at, &mut all, whole, &stop).ok(), Some(there), "{bad:?}, from {at}");
                    assert!(all[..there].iter().all(|x| [1, NOTHING].contains(x)), "{bad:?}, from {at}");
                    let good = all[..there].iter().filter(|x| **x == 1).count();
                    assert!(whole || at != 80_000 || good >= there - FINE, "{bad:?}: only {good} bytes were read");
                }
            }
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }
    /// A drive that goes away while somebody looks between two bad places has gone, and what it had is no damage.
    #[test]
    fn gone_between_bad_places() {
        let path = std::env::temp_dir().join(format!("furl-gone-between-{}", std::process::id()));
        std::fs::write(&path, vec![1; 1_000_000]).unwrap();
        let (code, stop) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new());
        let sector = |n: u64| n * FINE as u64..(n + 1) * FINE as u64;
        // the first two are the whole file and its first step, and then come both ends
        let places = Vec::from([sector(3), sector(8), sector(15)]);
        for lasts in [4, 5] {
            pretend_bad(BadDisk {
                file: path.clone(),
                places: places.clone(),
                code,
                lasts: Some(lasts),
                ..Default::default()
            });
            let (file, r, mut all) = (File::open(&path).unwrap(), Refused::default(), vec![0; 1_000_000]);
            let done = r.read(&file, 0, &mut all, false, &stop);
            assert!(matches!(&done, Err(Fault::Error(e)) if e.os_code == code), "after {lasts}: {done:?}");
            assert!(r.gone.get().is_some());
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }
    /// The file gets shorter after somebody has asked how long it is.
    #[test]
    fn a_file_that_gets_shorter() {
        let path = std::env::temp_dir().join(format!("furl-shorter-{}", std::process::id()));
        std::fs::write(&path, vec![1; 300_000]).unwrap();
        let (code, stop) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new());
        for ends in [8192, 200_704] {
            let places = Vec::from([8192..12_288, ends..ends + 4096]);
            pretend_bad(BadDisk { file: path.clone(), places, code, ..Default::default() });
            let (file, r, mut all) = (File::open(&path).unwrap(), Refused::default(), vec![7; 600_000]);
            assert_eq!(r.pick(&file, 0, &mut all, STEP, false, &stop).ok(), Some(300_000));
            assert!(all[..300_000].iter().all(|x| [1, NOTHING].contains(x)));
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }
    /// The same, wherever the new end lies, and how close to it a sector is bad.
    #[test]
    fn a_file_that_gets_shorter_beside_a_bad_sector() {
        let path = std::env::temp_dir().join(format!("furl-shorter-beside-{}", std::process::id()));
        let (code, stop) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new());
        let sector = |n: u64| n * FINE as u64..(n + 1) * FINE as u64;
        for size in [100_000usize, 65_536, 131_072, 131_073, 300_000, 262_145] {
            std::fs::write(&path, vec![1; size]).unwrap();
            for bad in [
                vec![0],
                vec![2],
                vec![size as u64 / 4096 - 1],
                vec![1, size as u64 / 4096],
                vec![2, 5, size as u64 / 4096 - 1],
            ] {
                let places: Vec<_> = bad.iter().map(|n| sector(*n)).filter(|x| x.start < size as u64).collect();
                pretend_bad(BadDisk { file: path.clone(), places: places.clone(), code, ..Default::default() });
                let (file, r, mut all) = (File::open(&path).unwrap(), Refused::default(), vec![7; 600_000]);
                let got = r.pick(&file, 0, &mut all, STEP, false, &stop).ok().unwrap();
                let stale = all[..got].iter().filter(|x| **x == 7).count();
                assert!(
                    stale == 0,
                    "{size} bytes, bad {bad:?}: says {got}, and {stale} of these are what was in memory before"
                );
            }
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }
    /// Whatever lies between two bad places is read, as long as the disk has not taken a minute for what it refuses there. Nobody asks for a sector again that has been refused.
    #[test]
    fn between_bad_places() {
        let path = std::env::temp_dir().join(format!("furl-between-{}", std::process::id()));
        std::fs::write(&path, vec![1; 1_000_000]).unwrap();
        let code = if cfg!(windows) { 23 } else { 5 };
        let sectors = |from: u64, to: u64| from * FINE as u64..to * FINE as u64;
        let places = Vec::from([sectors(3, 4), sectors(5, 6), sectors(20, 21), sectors(60, 90), sectors(200, 201)]);
        let disk = BadDisk { file: path.clone(), places: places.clone(), code, ..Default::default() };
        let (file, stop) = (File::open(&path).unwrap(), StopToken::new());
        for is_slow in [false, true] {
            pretend_bad(disk.clone());
            let r = Refused::default();
            r.between.store(if is_slow { 60_000_000 } else { 0 }, Ordering::Relaxed);
            for _ in 0..2 {
                let mut all = vec![0; 1_000_000];
                assert_eq!(r.read(&file, 0, &mut all, false, &stop).ok(), Some(all.len()));
                for (at, x) in (0..).zip(&all) {
                    let is_known = r.touches(&(at..at + 1));
                    assert_eq!(*x, if is_known { NOTHING } else { 1 }, "{at}");
                }
            }
            // the first and the last step are read from both sides in any case
            let given_up = [sectors(3, 6), sectors(16, 192), sectors(200, 201)];
            let known = if is_slow { Vec::from(given_up) } else { places.clone() };
            assert_eq!(*lock(&r.places), known, "slow: {is_slow}");
            let mut asked = repair(&path).unwrap().refused;
            asked.retain(|x| x.end - x.start == FINE as u64);
            let count = asked.len();
            asked.sort_unstable_by_key(|x| x.start);
            asked.dedup();
            assert_eq!(count, asked.len(), "somebody has asked for a sector again");
        }
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
    /// One place is enough to know that the disk is still there, if everything else is refused. But if that does not answer any more, the drive has gone.
    #[test]
    fn hardly_anything_is_left() {
        let path = std::env::temp_dir().join(format!("furl-hardly-anything-{}", std::process::id()));
        std::fs::write(&path, vec![1; 1_000_000]).unwrap();
        let code = if cfg!(windows) { 23 } else { 5 };
        let places = Vec::from([0..409_600, 413_696..1_000_000]);
        let disk = BadDisk { file: path.clone(), places, code, ..Default::default() };
        let (file, stop) = (File::open(&path).unwrap(), StopToken::new());
        for goes in [false, true] {
            pretend_bad(BadDisk { lasts: goes.then_some(0), ..disk.clone() });
            let (r, mut some, mut all) = (Refused::default(), vec![0; 100], vec![0; 300_000]);
            if goes {
                r.has_read(410_000);
            } else {
                assert!(r.read(&file, 410_000, &mut some, false, &stop).is_ok());
            }
            assert_eq!(r.read(&file, 0, &mut all, false, &stop).is_ok(), !goes);
            assert!(goes || all.iter().all(|x| *x == NOTHING));
        }
        repair(&path);
        drop(file);
        std::fs::remove_file(&path).unwrap();
    }
    /// Whatever is passed over begins with something that the disk refuses, and never has anything in it that somebody has read.
    #[test]
    fn what_is_good_is_not_passed_over() {
        const MB: u64 = 1 << 20;
        let path = std::env::temp_dir().join(format!("furl-passed-over-{}", std::process::id()));
        std::fs::File::create(&path).unwrap().set_len(100 * MB).unwrap();
        // the third one in a row ends the minute
        let (code, stop, takes) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new(), Duration::from_secs(30));
        let begins = 6 * MB + 5000;
        for size in [4 * MB, 2 * MB + 5001, 2 * MB + 9000] {
            let places = Vec::from([begins..20 * MB, 21 * MB..40 * MB]);
            pretend_bad(BadDisk { file: path.clone(), places, code, takes, ..Default::default() });
            let (file, r) = (File::open(&path).unwrap(), Refused::default());
            // how many bytes are those of the file
            let read = |at: u64, n: u64, whole: bool| {
                let mut some = vec![7; n as usize];
                assert_eq!(r.read(&file, at, &mut some, whole, &stop).ok(), Some(some.len()), "from {at}");
                some.iter().filter(|x| **x == 0).count() as u64
            };
            let refused = |mb: u64| assert_eq!(read(mb * MB, FINE as u64, true), 0);
            assert_eq!(read(20 * MB, MB, false), MB);
            // others have used up the minute when a large one comes whose front is good
            (30..32).for_each(refused);
            assert_eq!(read(4 * MB, size, false), begins / FINE as u64 * FINE as u64 - 4 * MB, "{size} bytes");
            // what has been read stays as it was, also in the middle of what is passed over
            assert_eq!(read(60 * MB, 10, false), 10);
            (13..16).for_each(refused);
            assert!(r.touches(&(19 * MB..19 * MB + 1)) && r.touches(&(22 * MB..22 * MB + 1)), "nothing is passed over");
            assert_eq!(read(20 * MB, MB, false), MB);
            // and it was good if somebody comes back with it a little later
            r.pass_over(70 * MB..80 * MB);
            r.knows(72 * MB..73 * MB);
            let touched = [71, 72, 73].map(|mb| r.touches(&(mb * MB..mb * MB + 1)));
            assert_eq!((touched, read(72 * MB, MB, false)), ([true, false, true], MB));
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }
    /// Time runs out between two bad places. What somebody has read there before stays what it is, now and later.
    #[test]
    fn what_was_read_between_bad_places() {
        const K: u64 = FINE as u64;
        let path = std::env::temp_dir().join(format!("furl-read-between-{}", std::process::id()));
        std::fs::write(&path, vec![1; 32 * FINE]).unwrap();
        let (code, stop) = (if cfg!(windows) { 23 } else { 5 }, StopToken::new());
        // as long as the disk answers at once, everything comes back; if it takes long, only what is known
        for (takes, others) in [(0, 1), (6, NOTHING)] {
            let (places, takes) = (Vec::from([0..11 * K, 15 * K..16 * K]), Duration::from_secs(takes));
            pretend_bad(BadDisk { file: path.clone(), places, code, takes, ..Default::default() });
            let (file, r) = (File::open(&path).unwrap(), Refused::default());
            let read = |at: u64, n: u64| {
                let mut some = vec![7; n as usize];
                assert_eq!(r.read(&file, at, &mut some, false, &stop).ok(), Some(some.len()));
                some
            };
            assert_eq!(read(13 * K, K), vec![1; FINE]);
            let all = read(0, 16 * K);
            let sector =
                |i: usize| all[i * FINE..][..FINE].iter().all(|x| *x == all[i * FINE]).then_some(all[i * FINE]);
            assert_eq!(
                (sector(5), sector(12), sector(13), sector(15)),
                (Some(NOTHING), Some(others), Some(1), Some(NOTHING))
            );
            assert_eq!((read(13 * K, K), r.touches(&(13 * K..14 * K))), (vec![1; FINE], false));
            assert_eq!(r.touches(&(12 * K..13 * K)), others == NOTHING, "whatever nobody has read is known");
        }
        repair(&path);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn places_are_kept_together() {
        let r = Refused::default();
        assert!(!r.touches(&(0..u64::MAX)));
        for part in [10..20, 40..50, 30..35, 20..25, 5..7] {
            r.add(part);
        }
        assert_eq!(*lock(&r.places), [5..7, 10..25, 30..35, 40..50]);
        r.add(24..41);
        r.add(100..101);
        assert_eq!(*lock(&r.places), [5..7, 10..50, 100..101]);
        for (part, rest) in [
            (7..10, vec![0..7, 10..20, 30..40]),
            (0..7, vec![10..20, 30..40]),
            (5..10, vec![0..5, 10..20, 30..40]),
            (3..4, vec![0..3, 4..7, 10..20, 30..40]),
            (3..35, vec![0..3, 35..40]),
            (0..40, vec![]),
        ] {
            let mut all = vec![0..7, 10..20, 30..40];
            leave_out(&mut all, &part);
            assert_eq!(all, rest, "{part:?}");
        }
        for (part, is) in
            [(0..5, false), (0..6, true), (7..10, false), (49..60, true), (50..100, false), (100..200, true)]
        {
            assert_eq!(r.touches(&part), is, "{part:?}");
        }
    }
}
