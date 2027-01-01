//! Archives that keep versions: the power fails while one is added or taken out, the system fails, and what they say about themselves is
//! wrong although every checksum is right.
use std::collections::BTreeMap;
use std::fs;
use std::panic;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::time::Instant;

use furl_backup::{Kept, pages_of};
use furl_engine::archive::container::{Container, HEADER_SIZE, SIGNATURE};
use furl_engine::archive::group::pack_small;
use furl_engine::archive::index::{Index, LATEST_VERSION};
use furl_engine::archive::ledger::{Book, Ledger, PAGE, Sheet};
use furl_engine::archive::older::{Prints, write_prints};
use furl_engine::base::bytes::ByteReader;
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::memory;
use furl_engine::base::pool::attempt;
use furl_engine::*;
use furl_tests::elsewhere::{self, Everywhere};
use furl_tests::server::{KEEPS_NOTES, as_the_server};
use furl_tests::{Content, Kind, Packer, Quietly, Rng, SmallGroups, Wrap, fingerprints, inputs_in, open_with, save};

use crate::damage::{odd_number, spoil_bytes};
use crate::desk::{Desk, Expected, Unmapped};
use crate::faults::{self, Fault, Op};
use crate::system::READ;
use crate::watch::{
    begin_case, begin_story, check, clear, count, end_case, full, judge, note, options, print_tally, run_cases, story,
};

/// What every version of an archive has: paths and checksums.
pub type Known = BTreeMap<u32, Vec<(String, u64, u64)>>;
pub fn list_of(a: &dyn Archive) -> Vec<(String, u64, u64)> {
    a.entries().iter().map(|e| (e.path.clone(), e.size, e.checksum)).collect()
}
pub fn versions_in(archive: &Path) -> Result<Known> {
    let a = open_with(archive, "")?;
    let is_flawed = !a.info().flaw.is_empty();
    // a test of all of it only says that then, and whoever says it needs a reason
    if !is_flawed || broken_page(archive).is_none() {
        a.check()?;
    }
    let numbers: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
    drop(a);
    let look = |n| {
        let a = open_version(archive, "", n, &StopToken::new())?;
        if is_flawed {
            a.check()?;
        }
        Ok((n, list_of(&*a)))
    };
    numbers.into_iter().map(look).collect()
}
/// Of a page that was begun and is not right: whether it still says that it is the one after the other. None if there is no such page. An archive of version 4 has zeros until its second version is written, and if there is
/// nothing behind the first one, that has not been begun.
fn broken_page(archive: &Path) -> Option<bool> {
    let file = fs::read(archive).unwrap_or_default();
    let (one, two) = (file.get(PAGE..2 * PAGE)?, file.get(2 * PAGE..3 * PAGE)?);
    let count = |page: &[u8]| u64::from_le_bytes(page[8..16].try_into().unwrap());
    let is_empty = |bytes: &[u8]| bytes.iter().all(|&b| b == 0);
    // the fifth number on a page says where the next data goes
    let ends_there = |page: &[u8]| {
        let mut numbers = ByteReader::new(&page[20..COPY]);
        (0..4).for_each(|_| _ = numbers.number());
        file.len() as u64 <= numbers.number()
    };
    [(one, two), (two, one)].into_iter().find_map(|(page, other)| {
        let is_right = page[..8] == hash_leaf(&page[8..], 0).to_le_bytes();
        let is_unused = is_empty(page) && is_empty(&other[COPY..]) && count(other) == 1 && ends_there(other);
        (!is_right && !is_unused).then(|| count(page) == count(other).wrapping_add(1))
    })
}
/// Where the copy of the header lies on a page.
const COPY: usize = PAGE - HEADER_SIZE;
/// Whether it says that there was something newer.
fn is_flawed(archive: &Path) -> bool {
    open_with(archive, "").is_ok_and(|a| !a.info().flaw.is_empty())
}

/// A folder that changes, and its archive.
pub struct Diary {
    folder: PathBuf,
    archive: PathBuf,
    c: Content,
    /// Listed before anything begins to fail.
    inputs: Vec<Input>,
}
impl Diary {
    pub fn new(desk: &Desk, rng: &mut Rng) -> Self {
        let mut c = Content::new("versions");
        c.rng = Rng::from(rng.number());
        let folder = desk.more.join("diary");
        clear(&folder);
        let mut x = Self { folder, archive: desk.archive.clone(), c, inputs: Vec::new() };
        for (i, kind) in
            [Kind::Text, Kind::Code, Kind::Table, Kind::Program, Kind::Random, Kind::Packed].iter().enumerate()
        {
            let size = 1 + x.c.rng.size(200_000);
            let data = x.c.make(*kind, size);
            save(x.folder.join(format!("{i}.dat")), data);
        }
        let data = x.c.make(Kind::Mixed, 400_000);
        save(x.folder.join("big/file.dat"), data);
        _ = fs::remove_file(&x.archive);
        x.inputs = inputs_in(&x.folder);
        x
    }
    pub fn change(&mut self) {
        for _ in 0..1 + self.c.rng.below(3) {
            let name = format!("{}.dat", self.c.rng.below(9));
            let path = if self.c.rng.one_in(4) { self.folder.join("big/file.dat") } else { self.folder.join(name) };
            let mut data = fs::read(&path).unwrap_or_default();
            let (at, n) = (self.c.rng.below(data.len() + 1), 1 + self.c.rng.size(3000));
            let more = self.c.any(n);
            match self.c.rng.below(6) {
                0 if data.len() < 100_000 => _ = fs::remove_file(&path),
                1 => save(&path, more),
                2 => save(self.folder.join("copy.dat"), &data),
                _ => {
                    data.splice(at..at, more);
                    save(&path, data);
                }
            }
        }
        self.inputs = inputs_in(&self.folder);
    }
    pub fn snapshot(&self) -> Result<Stats> {
        self.snapshot_of(&self.archive)
    }
    /// The same folder in another archive.
    pub fn snapshot_of(&self, archive: &Path) -> Result<Stats> {
        let o = CreateOptions { threads: options().threads, ..Default::default() };
        elsewhere::snapshot(archive, &self.inputs, &o, NO_PROGRESS, &StopToken::new())
    }
    pub fn forget(&self, numbers: &[u32]) -> Result<Stats> {
        let o = CreateOptions { threads: options().threads, ..Default::default() };
        forget(&self.archive, numbers, &o, NO_PROGRESS, &StopToken::new())
    }
    /// Something that is going to happen to the archive: either another version, or some that go.
    fn next(&mut self, known: &Known) -> Vec<u32> {
        self.change();
        let gone: Vec<u32> = known.keys().copied().filter(|_| self.c.rng.one_in(2)).collect();
        if known.len() < 3 || gone.len() == known.len() || self.c.rng.one_in(2) { Vec::new() } else { gone }
    }
    fn go_on(&self, gone: &[u32]) -> Result<Stats> {
        if gone.is_empty() { self.snapshot() } else { self.forget(gone) }
    }
}

/// What may be there when something was interrupted: everything from before, or everything from afterwards.
fn is_whole(archive: &Path, before: &Known, after: Option<&Known>, gone: &[u32]) -> bool {
    let Some(there) = check_versions(archive) else { return false };
    let is_before = there == *before;
    let is_after = match after {
        Some(after) => there == *after,
        // it is not known what the new one would have been
        None if gone.is_empty() => {
            before.iter().all(|(n, x)| there.get(n) == Some(x)) && there.len() == before.len() + 1
        }
        None => there.iter().all(|(n, x)| before.get(n) == Some(x)) && before.len() == there.len() + gone.len(),
    };
    check(is_before || is_after, format!("versions {:?} instead of {:?}", there.keys(), before.keys()))
}
pub fn check_versions(archive: &Path) -> Option<Known> {
    let there = versions_in(archive);
    if check(there.is_ok(), format!("an archive is damaged: {}", there.as_ref().err().map_or(String::new(), full))) {
        // or the next version has something else in place of what it is looking for
        let wrong = fingerprints(archive, "").map(|x| x.1.len());
        check(wrong == Some(0), format!("fingerprints do not say what is there: {wrong:?}"));
    }
    there.ok()
}

/// Turns an archive into one of those that Furl 1.5 has made: their header is written once more by whoever changes them, and there is no copy of it, nor a page that says that nobody has written there so far. What is in it
/// stays as it is.
fn as_an_older_one(file: &mut [u8]) {
    file[7] = 4;
    file[9..12].fill(0); // it did not say which Furl it was
    let check = hash_leaf(&file[..HEADER_SIZE - 8], 0);
    file[HEADER_SIZE - 8..HEADER_SIZE].copy_from_slice(&check.to_le_bytes());
    for page in file[PAGE..3 * PAGE].chunks_mut(PAGE) {
        if page[..8] == hash_leaf(&page[8..], 0).to_le_bytes() {
            if page[8..16] == [0; 8] {
                page.fill(0);
                continue;
            }
            // nor anything else behind what it tells
            let size = u32::from_le_bytes(page[16..20].try_into().unwrap()) as usize;
            page[20 + size..].fill(0);
            let check = hash_leaf(&page[8..], 0);
            page[..8].copy_from_slice(&check.to_le_bytes());
        }
    }
}
/// A page with the time in front of it.
fn is_note(op: &Op) -> bool {
    matches!(op, Op::Write(_, data) if data.len() == 8 + PAGE && data[8..16] == hash_leaf(&data[16..], 0).to_le_bytes())
}
/// A disk after a power failure: what was flushed is there, and of the rest some sectors are, others not. Of one that was being written, a part may be there, and something else instead of the rest.
fn after_a_failure(file: &[u8], ops: &[Op], until: usize, rng: &mut Rng) -> Vec<u8> {
    let sure = ops[..until].iter().rposition(|op| matches!(op, Op::Flush)).unwrap_or(0);
    let mut out = file.to_vec();
    let put = |out: &mut Vec<u8>, at: usize, data: &[u8]| {
        if out.len() < at + data.len() {
            out.resize(at + data.len(), 0);
        }
        out[at..at + data.len()].copy_from_slice(data);
    };
    let whole = rng.one_in(4); // or it comes at the end of a write
    let rubbish = rng.one_in(4); // or nothing of what was being written is as it should be
    for (i, op) in ops[..until].iter().enumerate() {
        let (sure, much) = (i < sure || whole, rng.below(4));
        match op {
            Op::Flush => {}
            Op::Size(n) if sure || rng.one_in(2) => out.resize(*n as usize, 0),
            Op::Size(_) => {}
            Op::Write(at, data) if sure => put(&mut out, *at as usize, data),
            Op::Write(at, data) => {
                let (mut at, mut data) = (*at as usize, &data[..]);
                while !data.is_empty() {
                    let n = data.len().min(512 - at % 512);
                    if !rubbish && rng.below(4) >= much {
                        put(&mut out, at, &data[..n]);
                    } else if rubbish || rng.one_in(2) {
                        let there = rng.below(n + 1);
                        put(&mut out, at, &data[..there]);
                        if rubbish || rng.one_in(2) {
                            let rest: Vec<u8> = (there..n).map(|_| rng.number() as u8).collect();
                            put(&mut out, at + there, &rest);
                        }
                    }
                    (at, data) = (at + n, &data[n..]);
                }
            }
        }
    }
    out
}

fn is_over(start: Instant) -> bool {
    start.elapsed().as_secs() >= if options().quick { 3 } else { 40 }
}

pub fn power(desk: &Desk, rng: &mut Rng) {
    power_of(desk, rng, false);
}
/// A backup server has the archives, and whatever has come to its disk by then, it goes on by itself.
pub fn power_of_a_server(desk: &Desk, rng: &mut Rng) {
    power_of(desk, rng, true);
}
fn power_of(desk: &Desk, rng: &mut Rng, is_served: bool) {
    let (before, start) = (story(), Instant::now());
    for round in 0..if options().quick { 3 } else { 30 } {
        let _small = (round % 3 == 1).then(|| SmallGroups::of(1));
        // in some rounds on another PC, where it is begun in its place
        let _elsewhere = if is_served { Everywhere::served(true) } else { Everywhere::if_(round % 4 == 2) };
        let mut diary = Diary::new(desk, rng);
        faults::record();
        let first = diary.snapshot();
        // the last page that a PC has sent, as it stands beside the archive, and the one before
        let (mut note, mut note_before) = (Vec::new(), Vec::new());
        for op in faults::recorded().into_iter().filter(is_note) {
            if let Op::Write(_, data) = op {
                note = data;
            }
        }
        check(note.is_empty() != is_served, "the first page is not noted, or by somebody else");
        if !check(first.is_ok(), "the first version fails") {
            return;
        }
        let Some(mut known) = check_versions(&diary.archive) else { return };
        for step in 0..8 {
            if is_over(start) {
                return print_tally();
            }
            let mut file = fs::read(&diary.archive).unwrap();
            let older = rng.one_in(2);
            if older {
                as_an_older_one(&mut file);
                fs::write(&diary.archive, &file).unwrap();
            }
            let gone = diary.next(&known);
            faults::record();
            let r = diary.go_on(&gone);
            let mut ops = faults::recorded();
            // The server notes every page in a file beside the archive, and that has to be on the disk before the page is begun.
            let noted_at = ops.iter().position(is_note).inspect(|&at| {
                check(matches!(ops.get(at + 1), Some(Op::Flush)), "a page is noted, but not for certain");
                if let Some(Op::Write(_, data)) = ops.drain(at..at + 2).next() {
                    note_before = std::mem::replace(&mut note, data);
                }
            });
            let what = if gone.is_empty() { "another version".into() } else { format!("versions {gone:?} go") };
            let what = if older { format!("{what} of an older archive") } else { what };
            begin_story(&format!("{before}; round {round}, step {step}, {what}"));
            if !check(r.is_ok(), format!("fails: {}", full(&r))) {
                return;
            }
            let now = fs::read(&diary.archive).unwrap();
            let replayed = after_a_failure(&file, &[&ops[..], &[Op::Flush]].concat(), ops.len() + 1, rng);
            check(replayed == now, "what was written down does not explain the file");
            let Some(after) = check_versions(&diary.archive) else { return };
            check(gone.is_empty() == (after.len() > known.len()), "it has not happened");
            for _ in 0..if options().quick { 12 } else { 60 } {
                // most of what has to be in order happens at the end
                let last = if rng.one_in(2) { ops.len() } else { ops.len().min(10) };
                let until = ops.len() - rng.below(last + 1);
                fs::write(&diary.archive, after_a_failure(&file, &ops, until, rng)).unwrap();
                begin_story(&format!(
                    "{before}; round {round}, step {step}, {what}; the power fails after {until} of {}",
                    ops.len()
                ));
                if is_served && !older {
                    // whatever has come to the disk, the server goes on by itself
                    let there = match noted_at {
                        Some(at) if until < at => note_before.clone(),
                        Some(at) if until == at => {
                            let some = &note[..*rng.pick(&[0, 100, note.len()])];
                            if rng.one_in(4) { vec![0; some.len()] } else { [&note_before[..], some].concat() }
                        }
                        _ => note.clone(),
                    };
                    fs::write(pages_of(&diary.archive), &there).unwrap();
                    let r = attempt(|| as_the_server(|| Kept::begin(&diary.archive).map(|_| ())));
                    check(r.is_ok(), "the server does not go on");
                    check(!is_flawed(&diary.archive), "the server leaves something that nobody can read");
                    // a version that counts stands there, too, or nobody could say later since when it has been there
                    let (file, now) = (fs::read(&diary.archive).unwrap(), open_with(&diary.archive, ""));
                    let is_noted = file[PAGE..3 * PAGE].chunks(PAGE).any(|page| there.ends_with(page));
                    let has_come = now.is_ok_and(|a| a.info().versions.len() > known.len());
                    check(!has_come || is_noted, "a version counts, and nobody can say since when");
                    _ = fs::remove_file(pages_of(&diary.archive));
                    count("the server goes on");
                }
                // by then whoever has asked for it has heard that it is done
                if until == ops.len() {
                    let is_there = versions_in(&diary.archive).is_ok_and(|now| now == after);
                    check(is_there, "it was done, and is gone after a power failure");
                }
                let flawed = is_flawed(&diary.archive);
                // Whoever adds a version always hears that it is lost. If some are forgotten, the lists go to the front in the end. Then nothing lies behind what the page before knows of, and if the
                // first sector of the new page has not come to the disk, it looks like the older one. Nothing is lost by that: the versions are the same.
                let must_be_heard = broken_page(&diary.archive).is_some_and(|says_so| says_so || gone.is_empty());
                check(flawed || !must_be_heard, "nobody hears that a page is broken");
                if is_whole(&diary.archive, &known, Some(&after), &gone) && rng.one_in(4) {
                    // whoever comes next must not be disturbed by what is left of it, but hears of it
                    let r = diary.snapshot();
                    let said = |r: &Stats| r.skipped.len() == usize::from(flawed) && r.stale.is_some() == flawed;
                    check(r.as_ref().is_ok_and(said), format!("the next one fails: {}", full(&r)));
                    check(!is_flawed(&diary.archive), "and does not put it right");
                    check_versions(&diary.archive);
                }
                count(if flawed { "the power has failed at a page" } else { "the power has failed" });
            }
            fs::write(&diary.archive, &now).unwrap();
            known = after;
        }
    }
    print_tally();
}
/// `begin`: lets something fail, which one of how many, and `end` counts them.
fn attempts(
    desk: &Desk, rng: &mut Rng, how: &str, begin: &dyn Fn(Option<i64>, bool), end: &dyn Fn() -> (i64, String),
    may_be: &dyn Fn(Errc) -> bool,
) {
    let (before, start) = (story(), Instant::now());
    for round in 0..if options().quick { 4 } else { 40 } {
        let _small = (round % 2 == 1).then(|| SmallGroups::of(1));
        let _unmapped = Unmapped::if_(round % 3 == 2);
        let _elsewhere = Everywhere::if_(round % 4 == 3);
        let mut diary = Diary::new(desk, rng);
        for _ in 0..4 {
            check(diary.snapshot().is_ok(), "a version fails without a reason");
            diary.change();
        }
        let Some(known) = check_versions(&diary.archive) else { return };
        let file = fs::read(&diary.archive).unwrap();
        for gone in [vec![], vec![1], vec![2, 3]] {
            memory::trim();
            begin(None, false);
            let r = diary.go_on(&gone);
            let all = end().0.max(1);
            check(r.is_ok(), format!("fails without a reason: {}", full(&r)));
            for _ in 0..if options().quick { 25 } else { 150 } {
                if is_over(start) {
                    return print_tally();
                }
                fs::write(&diary.archive, &file).unwrap();
                let (which, forever) = (rng.below(all as usize) as i64, rng.one_in(3));
                begin_story(&format!(
                    "{before}; round {round}, {gone:?} go; {how} {which} of {all} fails, forever {forever}"
                ));
                memory::trim();
                begin_case();
                begin(Some(which), forever);
                let r = panic::catch_unwind(panic::AssertUnwindSafe(|| diary.go_on(&gone)));
                note(end().1);
                end_case();
                let Ok(r) = r else {
                    check(false, "a panic gets out");
                    continue;
                };
                if let Err(e) = &r {
                    check(may_be(e.code), format!("gives another reason: {}", full(e)));
                }
                is_whole(&diary.archive, &known, None, &gone);
                if r.is_ok() {
                    let there = open_with(&diary.archive, "").map_or(0, |a| a.info().versions.len());
                    check(there != known.len(), "says that it has worked, but nothing has changed");
                }
                count(format!(
                    "{how}, {}: {}",
                    if gone.is_empty() { "snapshot" } else { "forget" },
                    if r.is_ok() { "works all the same" } else { "gives up" }
                ));
            }
        }
    }
    print_tally();
}
pub fn failing_system(desk: &Desk, rng: &mut Rng) {
    let begin = |which: Option<i64>, _| faults::begin(READ, which.map_or(Fault::None, Fault::Call));
    let end = || {
        let seen = faults::end();
        (seen.calls, seen.failed.to_string())
    };
    let blames = |c: Errc| matches!(c, Errc::Corrupt | Errc::NotAnArchive | Errc::Cancelled);
    attempts(desk, rng, "call", &begin, &end, &|c| !blames(c));
}
/// The same while a version goes to a backup server, on either side. Whatever is left of that, the server goes on by itself when somebody comes again.
pub fn failing_server(desk: &Desk, rng: &mut Rng) {
    KEEPS_NOTES.store(true, Relaxed);
    {
        let _served = Everywhere::served(true);
        let (before, start) = (story(), Instant::now());
        (0..if options().quick { 4 } else { 40 }).for_each(|round| failures_of(desk, rng, round, &before, start));
    }
    KEEPS_NOTES.store(false, Relaxed);
    print_tally();
}
fn failures_of(desk: &Desk, rng: &mut Rng, round: usize, before: &str, start: Instant) {
    let _small = (round % 2 == 1).then(|| SmallGroups::of(1));
    let mut diary = Diary::new(desk, rng);
    let notes = pages_of(&diary.archive);
    _ = fs::remove_file(&notes);
    for _ in 0..3 {
        check(diary.snapshot().is_ok(), "a version fails without a reason");
        diary.change();
    }
    let Some(known) = check_versions(&diary.archive) else { return };
    let was = [&diary.archive, &notes].map(|path| fs::read(path).unwrap());
    faults::begin(READ, Fault::None);
    check(diary.snapshot().is_ok(), "a version fails without a reason");
    let all = faults::end().calls.max(1);
    for _ in 0..if options().quick { 25 } else { 150 } {
        if is_over(start) {
            return;
        }
        fs::write(&diary.archive, &was[0]).unwrap();
        fs::write(&notes, &was[1]).unwrap();
        let (which, twice) = (rng.below(all as usize) as i64, rng.one_in(3));
        begin_story(&format!("{before}; round {round}, call {which} of {all} fails, twice: {twice}"));
        memory::trim();
        begin_case();
        faults::begin(READ, if twice { Fault::Twice(which) } else { Fault::Call(which) });
        let r = panic::catch_unwind(panic::AssertUnwindSafe(|| diary.snapshot()));
        note(faults::end().failed);
        end_case();
        let Ok(r) = r else {
            check(false, "a panic gets out");
            continue;
        };
        let next = attempt(|| as_the_server(|| Kept::begin(&diary.archive).map(|_| ())));
        check(next.is_ok(), "the server does not go on");
        check(!is_flawed(&diary.archive), "the server leaves something that nobody can read");
        is_whole(&diary.archive, &known, None, &[]);
        let there = versions_in(&diary.archive).map_or(0, |x| x.len());
        check(r.is_err() || there > known.len(), "says that it has worked, but nothing has changed");
        count(match (r.is_ok(), there > known.len()) {
            (true, _) => "works all the same",
            (false, true) => "gives up, but the version is there",
            (false, false) => "gives up",
        });
    }
}
/// A disk that puts something else down than it was given. Whatever says that it has worked must have noticed that it has not.
pub fn lying_disk(desk: &Desk, rng: &mut Rng) {
    let end = || (faults::writes(), "a wrong bit".into());
    attempts(desk, rng, "write", &|which, _| faults::lie(which), &end, &|c| c == Errc::Io);
}
pub fn no_memory(desk: &Desk, rng: &mut Rng) {
    for (what, requests) in [("large request", &faults::LARGE), ("little request", &faults::LITTLE)] {
        let end = || {
            let n = requests.count();
            requests.begin(None, false);
            (n, String::new())
        };
        let begin = |which, forever| requests.begin(which, forever);
        attempts(desk, rng, what, &begin, &end, &|c| matches!(c, Errc::OutOfMemory | Errc::Io));
    }
}

// ---- wrong things with right checksums

/// An archive taken apart.
struct Parts {
    book: Book,
    index: Index,
    /// What stands on the sheets: a list for every version, and fingerprints of both kinds.
    lists: Vec<Vec<u8>>,
    prints: [Vec<u8>; 2],
    /// Whether these do not say any more what is where.
    prints_lie: bool,
    /// Only the shelf with pieces that lie apart is wrong. Nobody needs it to read the archive.
    harmless: bool,
}
impl Parts {
    fn of(file: &Path) -> Self {
        let mut c = Container::open(file, "", &StopToken::new()).unwrap_or_else(|_| panic!("a good archive"));
        let sheets: Vec<Sheet> = c.book.as_ref().unwrap().versions.iter().map(|v| v.items).collect();
        let lists = sheets.iter().map(|s| c.read_sheet(s).unwrap_or_else(|_| panic!("a good sheet"))).collect();
        let Prints { own, scattered, .. } = Prints::load(&c).unwrap_or_else(|_| panic!("good fingerprints"));
        let prints = [own, scattered].map(|shelf| write_prints(&shelf.all));
        let book = *c.book.take().unwrap();
        Self { book, index: std::mem::take(&mut c.index), lists, prints, prints_lie: false, harmless: false }
    }
    /// All sheets once more behind everything, whatever stands on them, and a page that knows of them. Some more of that is wrong if it may.
    fn put_together(&mut self, file: &mut Vec<u8>, lies: bool, rng: &mut Rng) {
        let sometimes = |rng: &mut Rng| lies && rng.one_in(8);
        let mut serial = self.book.ledger.next_serial;
        let mut put = |plain: &[u8], file: &mut Vec<u8>| {
            let packed = pack_small(plain);
            let (at, size) = (file.len() as u64, packed.len() as u64);
            file.extend_from_slice(&packed);
            serial += 1;
            Sheet { at, size, check: hash_leaf(&packed, 0), serial, plain: plain.len() as u64 }
        };
        for (v, list) in self.book.versions.iter_mut().zip(&self.lists) {
            v.items = put(list, file);
        }
        if sometimes(rng) {
            let v = rng.below(self.book.versions.len());
            let sheet = &mut self.book.versions[v].items;
            let x = if rng.one_in(2) { &mut sheet.at } else { &mut sheet.size };
            *x = odd_number(*x, rng);
            note(format!("the list of version {v} lies elsewhere: {sheet:?}"));
        }
        let mut groups = furl_engine::base::bytes::ByteWriter::new();
        Index::write_groups(&self.index.groups, &mut groups, LATEST_VERSION);
        let mut groups = groups.into_data();
        let mut versions = Book::write_versions(&self.book.versions);
        if sometimes(rng) {
            let of_groups = rng.one_in(2);
            note(if of_groups { "sheet of groups" } else { "sheet of versions" });
            spoil_bytes(if of_groups { &mut groups } else { &mut versions }, rng);
        }
        let ledger = &mut self.book.ledger;
        ledger.prints = vec![put(&self.prints[0], file)];
        ledger.scattered = vec![put(&self.prints[1], file)];
        ledger.groups = vec![put(&groups, file)];
        ledger.versions = vec![put(&versions, file)];
        (ledger.count, ledger.end) = (ledger.count + 1, file.len() as u64);
        if sometimes(rng) {
            let all = [&mut ledger.versions, &mut ledger.groups, &mut ledger.prints, &mut ledger.scattered];
            let sheet = &mut all.into_iter().nth(rng.below(4)).unwrap()[0];
            let which = rng.below(3);
            let x = [&mut sheet.at, &mut sheet.size, &mut sheet.plain].into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of a sheet is {x}"));
        }
        if sometimes(rng) {
            let which = rng.below(6);
            let l = &mut *ledger;
            let all = [&mut l.stream, &mut l.held, &mut l.next_version, &mut l.next_serial, &mut l.end, &mut l.count];
            let x = all.into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of the page is {x}"));
        }
        if self.harmless && rng.one_in(2) {
            let (sheet, which) = (&mut ledger.scattered[0], rng.below(4));
            let all = [&mut sheet.at, &mut sheet.size, &mut sheet.plain, &mut sheet.check];
            let x = all.into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of the sheet is {x}"));
        }
        let mut header: [u8; HEADER_SIZE] = file[..HEADER_SIZE].try_into().unwrap();
        if sometimes(rng) {
            let at = SIGNATURE.len() + rng.below(HEADER_SIZE - 8 - SIGNATURE.len());
            header[at] = rng.number() as u8;
            let check = hash_leaf(&header[..HEADER_SIZE - 8], 0);
            header[HEADER_SIZE - 8..].copy_from_slice(&check.to_le_bytes());
            note("the copy of the header says something else");
        }
        let mut page = ledger.page(&header, None).unwrap_or_else(|_| panic!("no memory for a page"));
        if self.harmless && rng.one_in(3) {
            note("the end of the page");
            let from = 20 + u32::from_le_bytes(page[16..20].try_into().unwrap()) as usize;
            for _ in 0..1 + rng.below(3) {
                let most = if rng.one_in(2) { 8 } else { COPY - from };
                page[from + rng.below(most)] = rng.number() as u8;
            }
            let check = hash_leaf(&page[8..], 0);
            page[..8].copy_from_slice(&check.to_le_bytes());
        }
        let place = ledger.place() as usize;
        let older = rng.below(6);
        if older < 4 {
            note("no older page");
            file[PAGE..3 * PAGE].fill(0);
        }
        if older == 3 {
            note("but one that says so");
            let nothing = Ledger::new().page(&header, None).unwrap_or_else(|_| panic!("no memory for a page"));
            file[3 * PAGE - place..][..PAGE].copy_from_slice(&nothing);
        }
        file[place..place + PAGE].copy_from_slice(&page);
        if rng.one_in(4) {
            note("no header, but a copy");
            let from = if rng.one_in(2) { 0 } else { rng.below(HEADER_SIZE) };
            file[from..HEADER_SIZE].iter_mut().for_each(|x| *x = rng.number() as u8);
        }
    }
    fn spoil(&mut self, rng: &mut Rng) {
        let count = self.index.groups.len();
        let g = rng.below(count.max(1));
        match rng.below(8) {
            0 => {
                let k = rng.below(self.lists.len());
                note(format!("list {k}"));
                spoil_bytes(&mut self.lists[k], rng);
            }
            1 => {
                let kind = rng.below(2);
                note(["fingerprints", "fingerprints of pieces that lie apart"][kind]);
                spoil_bytes(&mut self.prints[kind], rng);
                self.prints_lie = true;
            }
            2 if count != 0 => {
                let g = &mut self.index.groups[g];
                let which = rng.below(5);
                let x = [&mut g.at, &mut g.size, &mut g.start, &mut g.held, &mut g.raw_size]
                    .into_iter()
                    .nth(which)
                    .unwrap();
                *x = odd_number(*x, rng);
                note(format!("number {which} of a group is {x}"));
            }
            3 if count != 0 => {
                // payloads in pieces, as they should be or not
                let g = &mut self.index.groups[g];
                let cut =
                    (1 + rng.size(g.size as usize) as u64, if rng.one_in(2) { g.at } else { rng.number() % (2 << 20) });
                note(format!("cut {cut:?}"));
                g.cuts.push(cut);
            }
            4 if count > 1 => {
                let (a, b) = (g, rng.below(count));
                note(format!("groups {a} and {b} exchanged"));
                self.index.groups.swap(a, b);
            }
            5 if count != 0 => {
                note("a group is gone");
                self.index.groups.remove(g);
            }
            6 if count != 0 && !self.index.groups[g].repeats.is_empty() => {
                let all = &mut self.index.groups[g].repeats;
                let i = rng.below(all.len());
                let from = odd_number(all[i].from as u64, rng) as i64;
                note(format!("a copy comes from {from} instead of {}", all[i].from));
                all[i].from = from;
            }
            _ => {
                let k = rng.below(self.book.versions.len());
                let v = &mut self.book.versions[k];
                match rng.below(6) {
                    0 => v.back = odd_number(v.back.into(), rng) as u32,
                    1 => v.about.number = odd_number(v.about.number.into(), rng) as u32,
                    2 => v.about.files = odd_number(v.about.files.into(), rng) as u32,
                    3 => v.by = odd_number(v.by.into(), rng) as u32,
                    4 => v.proven = !v.proven,
                    _ => v.about.bytes = odd_number(v.about.bytes, rng),
                }
                note(format!("version {k} is {:?}, {} back, by {}, {}", v.about, v.back, v.by, v.proven));
            }
        }
    }
}

pub fn run(seconds: f64) {
    let mut rng = Rng::from(options().seed);
    let desk = Desk::new();
    let mut bases: Vec<Vec<u8>> = Vec::new();
    let mut diary = Diary::new(&desk, &mut rng);
    for i in 0..6 {
        let _small = (i % 2 == 1).then(|| SmallGroups::of(1));
        diary = Diary::new(&desk, &mut rng);
        for _ in 0..2 + i {
            check(diary.snapshot().is_ok(), "a version cannot be made");
            diary.change();
        }
        if i > 3 {
            check(diary.forget(&[2]).is_ok(), "a version does not go");
        }
        bases.push(fs::read(&diary.archive).unwrap());
    }
    run_cases("versions", seconds, |rng| {
        if rng.one_in(8) {
            return come_and_go(&desk, rng);
        }
        let k = rng.below(bases.len());
        note(format!("archive {k}"));
        let mut file = bases[k].clone();
        fs::write(&desk.archive, &file).unwrap();
        let mut parts = Parts::of(&desk.archive);
        let good = rng.one_in(6);
        parts.harmless = good && !rng.one_in(3);
        if parts.harmless {
            note("only the list of pieces that lie apart is wrong");
            parts.prints_lie = rng.one_in(2);
            if parts.prints_lie {
                spoil_bytes(&mut parts.prints[1], rng);
            }
        } else if good {
            note("as it is");
        } else {
            (0..rng.below(3)).for_each(|_| parts.spoil(rng));
        }
        parts.put_together(&mut file, !good, rng);
        memory::trim();
        let expected = Expected { good, ..Default::default() };
        desk.try_everything(&file, "", rng, expected);
        use_versions(&desk, &file, &diary, rng, good, parts.prints_lie);
    });
    print_tally();
}
/// Packed files come and go with their contents, and so do versions. What had gone comes back, packed in another way or as it is. One file stays that takes many notes, and these can take the place of contents that have gone: nobody must take one for the other.
fn come_and_go(desk: &Desk, rng: &mut Rng) {
    note("packed files come and go");
    let folder = desk.more.join("packed");
    clear(&folder);
    _ = fs::remove_file(&desk.archive);
    let mut c = Content::new("packed");
    c.rng = Rng::from(rng.number());
    // the others are hardly longer than a piece that has a fingerprint
    let sizes: Vec<usize> = [800_000].into_iter().chain((0..3 + rng.below(4)).map(|_| 66_000)).collect();
    let mut make = |least: usize| {
        let (kind, size) = (*c.rng.pick(&[Kind::Text, Kind::Code, Kind::Table]), least + c.rng.size(least / 2));
        c.make(kind, size)
    };
    let all: Vec<Vec<u8>> = sizes.into_iter().map(&mut make).collect();
    let pack = |i: usize, rng: &mut Rng| {
        let packer = Packer { surprise: Some(if i == 0 { 3 } else { 3 + rng.below(100) }), ..Packer::any(rng) };
        save(folder.join(format!("{i}.z")), Wrap::Zlib.around(&packer.pack(&all[i], rng), &all[i], rng));
    };
    pack(0, rng);
    let level = *rng.pick(&[Level::Balanced, Level::Maximum]);
    let o = CreateOptions { threads: options().threads, level, ..Default::default() };
    let mut known = Known::new();
    begin_case();
    for _ in 0..3 + rng.below(4) {
        for (i, data) in all.iter().enumerate().skip(1) {
            match rng.below(6) {
                0 | 1 => ["txt", "z"].iter().for_each(|x| _ = fs::remove_file(folder.join(format!("{i}.{x}")))),
                2 => save(folder.join(format!("{i}.txt")), data),
                3 => pack(i, rng),
                _ => {}
            }
        }
        // a group is only packed again if enough of it has gone
        let noise: Vec<u8> = (0..rng.size(300_000)).map(|_| rng.number() as u8).collect();
        save(folder.join("noise"), noise);
        let r = snapshot(&desk.archive, &inputs_in(&folder), &o, NO_PROGRESS, &StopToken::new());
        judge("snapshot", &r);
        check(r.is_ok(), "another version cannot be made");
        let Some(there) = check_versions(&desk.archive).filter(|_| r.is_ok()) else { break };
        let is_as_before = known.iter().all(|(n, x)| there.get(n) == Some(x)) && there.len() == known.len() + 1;
        check(is_as_before, "other versions are not what they were");
        known = there;
        let mut gone: Vec<u32> = known.keys().copied().filter(|_| rng.one_in(2)).collect();
        gone.truncate(known.len() - 1);
        if gone.is_empty() {
            continue;
        }
        note(format!("without {gone:?}"));
        let r = forget(&desk.archive, &gone, &o, NO_PROGRESS, &StopToken::new());
        judge("forget", &r);
        check(r.is_ok(), "versions cannot go");
        known.retain(|n, _| !gone.contains(n));
        let Some(there) = check_versions(&desk.archive).filter(|_| r.is_ok()) else { break };
        check(there == known, "versions that stay are not what they were");
    }
    end_case();
}
/// Looks into every version, adds one and takes some out. `prints_lie`: what is copied from older versions comes from the wrong places.
fn use_versions(desk: &Desk, file: &[u8], diary: &Diary, rng: &mut Rng, good: bool, prints_lie: bool) {
    fs::write(&desk.archive, file).unwrap();
    begin_case();
    let (numbers, refused): (Vec<u32>, _) = match open_with(&desk.archive, "") {
        Ok(a) => (a.info().versions.iter().map(|v| v.number).collect(), None),
        // what is no archive at all cannot keep versions either
        Err(e) if e.code == Errc::NotAnArchive => (Vec::new(), Some(Errc::InvalidArgument)),
        Err(e) => (Vec::new(), Some(e.code)),
    };
    for &n in numbers.iter().take(4) {
        note(format!("version {n}"));
        let r = open_version(&desk.archive, "", n, &StopToken::new());
        judge("open version", &r);
        if let Ok(a) = r
            && a.info().bytes_unpacked < 300 << 20
        {
            let r = a.check();
            judge("test version", &r);
            check(r.is_ok() || !good, "a good version is damaged");
        }
    }
    if rng.one_in(2) {
        note("another version");
        let r = diary.snapshot();
        if prints_lie && r.as_ref().is_err_and(|e| e.detail == NOT_READ_BACK) {
            // That is noticed before the new version counts. All others are what they were.
            count("fingerprints that lie are noticed");
            let there = open_with(&desk.archive, "").map(|a| a.info().versions.iter().map(|v| v.number).collect());
            check(there.is_ok_and(|there: Vec<u32>| there == numbers), "other versions are there now");
        } else if r.is_ok() || r.as_ref().err().map(|e| e.code) != refused {
            // what nobody can open, nobody can add to either, for the same reason
            judge("snapshot", &r);
            check(r.is_ok() || !good, "a good archive takes no other version");
        }
        if r.is_ok() {
            let a = open_with(&desk.archive, "");
            if check(a.is_ok(), "an archive cannot be opened after a successful snapshot") {
                let a = a.unwrap();
                let last = a.info().version;
                drop(a);
                check(!numbers.contains(&last), "the new version is not there");
                let a = open_version(&desk.archive, "", last, &StopToken::new());
                check(a.is_ok_and(|a| a.check().is_ok() || !good), "the new version is damaged");
            }
        }
    }
    if !numbers.is_empty() && rng.one_in(2) {
        let mut gone: Vec<u32> = numbers.iter().copied().filter(|_| rng.one_in(2)).collect();
        if gone.len() == numbers.len() {
            gone.pop(); // one has to stay
        }
        note(format!("without {gone:?}"));
        let r = diary.forget(&gone);
        judge("forget", &r);
        check(r.is_ok() || !good, "no version of a good archive can go");
        if r.is_ok() {
            let a = open_with(&desk.archive, "");
            if check(a.is_ok(), "an archive cannot be opened after versions have gone") {
                let a = a.unwrap();
                check(a.info().versions.iter().all(|v| !gone.contains(&v.number)), "versions are still there");
                check(!good || a.check().is_ok(), "a good archive is damaged after versions have gone");
            }
        }
    }
    end_case();
}
