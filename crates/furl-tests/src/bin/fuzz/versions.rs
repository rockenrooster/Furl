//! Archives that keep versions: the power fails while one is added or taken out, the system fails, and what they say about themselves is
//! wrong although every checksum is right.
use std::collections::BTreeMap;
use std::fs;
use std::panic;
use std::path::{Path, PathBuf};
use std::time::Instant;

use furl_engine::archive::container::Container;
use furl_engine::archive::group::pack_small;
use furl_engine::archive::index::{Index, LATEST_VERSION};
use furl_engine::archive::ledger::{Book, PAGE, Sheet};
use furl_engine::archive::older::{Prints, write_prints};
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::memory;
use furl_engine::*;
use furl_tests::{Content, Kind, Quietly, Rng, SmallGroups, inputs_in, open_with, save};
use windows_sys::Win32::System::Memory::FILE_MAP_READ;

use crate::damage::{odd_number, spoil_bytes};
use crate::desk::{Desk, Expected, Unmapped};
use crate::faults::{self, Fault, Op};
use crate::watch::{
    begin_case, begin_story, check, clear, count, end_case, full, judge, note, options, print_tally, run_cases, story,
};

/// What every version of an archive has: paths and checksums.
type Known = BTreeMap<u32, Vec<(String, u64, u64)>>;
fn list_of(a: &dyn Archive) -> Vec<(String, u64, u64)> {
    a.entries().iter().map(|e| (e.path.clone(), e.size, e.checksum)).collect()
}
fn versions_in(archive: &Path) -> Result<Known> {
    let a = open_with(archive, "")?;
    a.check()?;
    let numbers: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
    drop(a);
    numbers.into_iter().map(|n| Ok((n, list_of(&*open_version(archive, "", n, &StopToken::new())?)))).collect()
}

/// A folder that changes, and its archive.
struct Diary {
    folder: PathBuf,
    archive: PathBuf,
    c: Content,
    /// Listed before anything begins to fail.
    inputs: Vec<Input>,
}
impl Diary {
    fn new(desk: &Desk, rng: &mut Rng) -> Self {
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
    fn change(&mut self) {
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
    fn snapshot(&self) -> Result<Stats> {
        let o = CreateOptions { threads: options().threads, ..Default::default() };
        snapshot(&self.archive, &self.inputs, &o, NO_PROGRESS, &StopToken::new())
    }
    fn forget(&self, numbers: &[u32]) -> Result<Stats> {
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
fn check_versions(archive: &Path) -> Option<Known> {
    let there = versions_in(archive);
    check(there.is_ok(), format!("an archive is damaged: {}", there.as_ref().err().map_or(String::new(), full)));
    there.ok()
}

/// A disk after a power failure: what was flushed is there, and of the rest some sectors are, others not.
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
                    if rng.below(4) >= much {
                        put(&mut out, at, &data[..n]);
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
    let (before, start) = (story(), Instant::now());
    for round in 0..if options().quick { 3 } else { 30 } {
        let _small = (round % 3 == 1).then(|| SmallGroups::of(1));
        let mut diary = Diary::new(desk, rng);
        if !check(diary.snapshot().is_ok(), "the first version fails") {
            return;
        }
        let Some(mut known) = check_versions(&diary.archive) else { return };
        for step in 0..8 {
            if is_over(start) {
                return print_tally();
            }
            let file = fs::read(&diary.archive).unwrap();
            let gone = diary.next(&known);
            faults::record();
            let r = diary.go_on(&gone);
            let ops = faults::recorded();
            let what = if gone.is_empty() { "another version".into() } else { format!("versions {gone:?} go") };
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
                let until = rng.below(ops.len() + 1);
                fs::write(&diary.archive, after_a_failure(&file, &ops, until, rng)).unwrap();
                begin_story(&format!(
                    "{before}; round {round}, step {step}, {what}; the power fails after {until} of {}",
                    ops.len()
                ));
                if is_whole(&diary.archive, &known, Some(&after), &gone) && rng.one_in(4) {
                    // whoever comes next must not be disturbed by what is left of it
                    let r = diary.snapshot();
                    check(r.as_ref().is_ok_and(|r| r.skipped.is_empty()), format!("the next one fails: {}", full(&r)));
                    check_versions(&diary.archive);
                }
                count("the power has failed");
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
    let begin = |which: Option<i64>, _| faults::begin(FILE_MAP_READ, which.map_or(Fault::None, Fault::Call));
    let end = || {
        let seen = faults::end();
        (seen.calls, seen.failed.to_string())
    };
    let blames = |c: Errc| matches!(c, Errc::Corrupt | Errc::NotAnArchive | Errc::Cancelled);
    attempts(desk, rng, "call", &begin, &end, &|c| !blames(c));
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
    /// What stands on the sheets: a list for every version, and fingerprints.
    lists: Vec<Vec<u8>>,
    prints: Vec<u8>,
}
impl Parts {
    fn of(file: &Path) -> Self {
        let mut c = Container::open(file, "", &StopToken::new()).unwrap_or_else(|_| panic!("a good archive"));
        let sheets: Vec<Sheet> = c.book.as_ref().unwrap().versions.iter().map(|v| v.items).collect();
        let lists = sheets.iter().map(|s| c.read_sheet(s).unwrap_or_else(|_| panic!("a good sheet"))).collect();
        let prints = write_prints(&Prints::load(&c).unwrap_or_else(|_| panic!("good fingerprints")).all);
        let book = *c.book.take().unwrap();
        Self { book, index: std::mem::take(&mut c.index), lists, prints }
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
        ledger.prints = vec![put(&self.prints, file)];
        ledger.groups = vec![put(&groups, file)];
        ledger.versions = vec![put(&versions, file)];
        (ledger.count, ledger.end) = (ledger.count + 1, file.len() as u64);
        if sometimes(rng) {
            let all = [&mut ledger.versions, &mut ledger.groups, &mut ledger.prints];
            let sheet = &mut all.into_iter().nth(rng.below(3)).unwrap()[0];
            let which = rng.below(3);
            let x = [&mut sheet.at, &mut sheet.size, &mut sheet.plain].into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of a sheet is {x}"));
        }
        if sometimes(rng) {
            let which = rng.below(5);
            let l = &mut *ledger;
            let all = [&mut l.stream, &mut l.held, &mut l.next_version, &mut l.next_serial, &mut l.end];
            let x = all.into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of the page is {x}"));
        }
        let page = ledger.page(None).unwrap_or_else(|_| panic!("no memory for a page"));
        let place = ledger.place() as usize;
        if rng.one_in(2) {
            note("no older page");
            file[PAGE..3 * PAGE].fill(0);
        }
        file[place..place + PAGE].copy_from_slice(&page);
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
                note("fingerprints");
                spoil_bytes(&mut self.prints, rng);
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
                match rng.below(4) {
                    0 => v.back = odd_number(v.back.into(), rng) as u32,
                    1 => v.about.number = odd_number(v.about.number.into(), rng) as u32,
                    2 => v.about.files = odd_number(v.about.files.into(), rng) as u32,
                    _ => v.about.bytes = odd_number(v.about.bytes, rng),
                }
                note(format!("version {k} is {:?}, {} back", v.about, v.back));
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
        let k = rng.below(bases.len());
        note(format!("archive {k}"));
        let mut file = bases[k].clone();
        fs::write(&desk.archive, &file).unwrap();
        let mut parts = Parts::of(&desk.archive);
        let honest = rng.one_in(20);
        if honest {
            note("as it is");
        } else {
            (0..rng.below(3)).for_each(|_| parts.spoil(rng));
        }
        parts.put_together(&mut file, !honest, rng);
        memory::trim();
        let expected = Expected { good: honest, ..Default::default() };
        desk.try_everything(&file, "", rng, expected);
        use_versions(&desk, &file, &diary, rng, honest);
    });
    print_tally();
}
/// Looks into every version, adds one and takes some out.
fn use_versions(desk: &Desk, file: &[u8], diary: &Diary, rng: &mut Rng, good: bool) {
    fs::write(&desk.archive, file).unwrap();
    begin_case();
    let numbers: Vec<u32> = match open_with(&desk.archive, "") {
        Ok(a) => a.info().versions.iter().map(|v| v.number).collect(),
        Err(_) => Vec::new(),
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
        judge("snapshot", &r);
        if r.is_ok() {
            let a = open_with(&desk.archive, "");
            if check(a.is_ok(), "an archive cannot be opened after a successful snapshot") {
                let a = a.unwrap();
                let last = a.info().version;
                drop(a);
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
        if r.is_ok() {
            let a = open_with(&desk.archive, "");
            if check(a.is_ok(), "an archive cannot be opened after versions have gone") && good {
                check(a.unwrap().check().is_ok(), "a good archive is damaged after versions have gone");
            }
        }
    }
    end_case();
}
