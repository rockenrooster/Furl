//! What was there before, when something goes wrong: archives and files that a job is about to replace, on a system that fails and on a disk that is full. And a
//! system that does things by halves, which is no reason to give up.
use std::collections::BTreeMap;
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::time::Instant;

use furl_engine::*;
use furl_tests::{Content, Kind, Rng, files_in, input, make, open_with, with_7zip, with_library};

use crate::desk::{Desk, Unmapped, plain};
use crate::faults::{self, Fault};
use crate::system::{READ, handles_and_threads, usage};
use crate::watch::{begin_case, begin_story, check, clear, count, end_case, enough, full, note, print_tally, story};
use crate::watch::{options, save_file};

type Files = BTreeMap<String, Vec<u8>>;

struct Table<'a> {
    desk: &'a Desk,
    password: &'static str,
    archive: std::path::PathBuf,
    old: Files,
    new: Files,
    /// The archives of both, and the old one with the new files put in.
    old_archive: Vec<u8>,
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Job {
    Create,
    Add,
    Extract,
}
impl Table<'_> {
    fn options(&self) -> CreateOptions {
        let password = self.password.to_string();
        CreateOptions { level: Level::Fast, threads: options().threads, password, ..Default::default() }
    }
    fn put(folder: &Path, files: &Files) {
        for (name, data) in files {
            let path = folder.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            save_file(&path, data);
        }
    }
    fn begin(&self, job: Job) {
        clear(&self.desk.out);
        if job == Job::Extract {
            Self::put(&self.desk.out, &self.old);
        } else {
            save_file(&self.archive, &self.old_archive);
        }
    }
    fn run(&self, job: Job, new_archive: &Path) -> Result<Stats> {
        self.run_until(job, new_archive, &StopToken::new())
    }
    fn run_until(&self, job: Job, new_archive: &Path, stop: &StopToken) -> Result<Stats> {
        let inputs = [input(self.desk.more.join("new/in"), "in")];
        match job {
            Job::Create => create(&self.archive, &inputs, &self.options(), NO_PROGRESS, stop),
            Job::Add => {
                let add = UpdateRequest { add: inputs.into(), ..Default::default() };
                update(&self.archive, &add, &self.options(), NO_PROGRESS, stop)
            }
            Job::Extract => {
                let x = ExtractOptions { threads: options().threads, ..Default::default() };
                open_with(new_archive, self.password)?.extract(&[], &self.desk.out, &x, NO_PROGRESS, stop)
            }
        }
    }
    /// What is there now is what was there before, or the whole of the new. `done`: somebody has been told that it worked.
    fn look(&self, job: Job, done: Option<&Stats>, what: &str) {
        // itself, or a folder that it lies in
        let told = |name: &str| {
            let from = if job == Job::Extract { self.desk.out.clone() } else { self.desk.more.join("new") };
            let place = plain(&from.join(name));
            let is_in = |folder: &str| place.strip_prefix(folder).is_some_and(|x| x.is_empty() || x.starts_with('\\'));
            done.is_some_and(|s| s.skipped.iter().any(|x| is_in(&plain(&x.path))))
        };
        let there = if job == Job::Extract {
            files_in(&self.desk.out)
        } else {
            let now = fs::read(&self.archive).unwrap_or_default();
            if done.is_none() {
                check(now == self.old_archive, format!("{what}: the old archive is not what it was"));
                return;
            }
            let to = self.desk.out.join("look");
            let a = open_with(&self.archive, self.password);
            let r = a.and_then(|a| a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &StopToken::new()));
            if !check(r.is_ok(), format!("{what}: it is said to have worked, but {}", full(&r))) {
                return;
            }
            files_in(&to)
        };
        for (name, data) in &self.new {
            let is = there.get(name);
            let right = is == Some(data);
            // a file that could not be read is not in a new archive, and in an old one it stays as it was
            let old = is == self.old.get(name) || is.is_none() && job != Job::Extract;
            check(
                right || old && (done.is_none() || told(name)),
                format!("{what}: {name:?} is neither old nor new, or nobody was told"),
            );
        }
        let other = there.keys().find(|name| !self.new.contains_key(*name));
        check(other.is_none(), format!("{what}: there is {other:?} as well"));
    }
    fn nothing_left(&self, what: &str) {
        for folder in [&self.desk.more, &self.desk.out] {
            let left = files_in(folder).into_keys().find(|name| name.ends_with(".tmp"));
            check(left.is_none(), format!("{what}: {left:?} was left behind"));
        }
    }
}

fn set<'a>(
    desk: &'a Desk, rng: &mut Rng, archive: &str, password: &'static str,
) -> Option<(Table<'a>, std::path::PathBuf)> {
    let kind = archive.rsplit('.').next().unwrap();
    if kind == "7z" && !with_7zip() || kind != "furl" && !with_library() {
        println!("  the system has no library for that");
        return None;
    }
    let mut c = Content::new("older");
    c.rng = Rng::from(rng.number());
    let mut version = |scale: usize| {
        let mut files = Files::new();
        for (name, kind, size) in [
            ("text", Kind::Text, 300_000),
            ("deep/noise", Kind::Random, 400_000),
            ("program", Kind::Program, 200_000),
            ("small", Kind::Text, 700),
        ] {
            files.insert(format!("in/{name}"), c.make(kind, size * scale / 2));
        }
        files
    };
    let (old, new) = (version(1), version(2));
    clear(&desk.more);
    let mut t = Table { desk, password, archive: desk.more.join(archive), old, new, old_archive: Vec::new() };
    Table::put(&desk.more.join("old"), &t.old);
    Table::put(&desk.more.join("new"), &t.new);
    let new_archive = desk.more.join(format!("new {archive}"));
    let packed = make(&t.archive, &[input(desk.more.join("old/in"), "in")], &t.options())
        .and_then(|_| make(&new_archive, &[input(desk.more.join("new/in"), "in")], &t.options()));
    if !check(packed.is_ok(), format!("cannot be made: {}", full(&packed))) {
        return None;
    }
    t.old_archive = fs::read(&t.archive).unwrap();
    Some((t, new_archive))
}

/// Something fails in the middle, or the disk is full from some moment on. Then there is an error, what was there before is still there, and nothing else is. When all is well again the same job works.
pub fn failing(desk: &Desk, rng: &mut Rng, archive: &str, password: &'static str) {
    let Some((t, new_archive)) = set(desk, rng, archive, password) else { return };
    let before = story();
    for job in [Job::Create, Job::Add, Job::Extract] {
        for full_disk in [false, true] {
            let _unmapped = Unmapped::if_(rng.one_in(2));
            t.begin(job);
            faults::begin(READ, Fault::None);
            faults::fill(None);
            let r = t.run(job, &new_archive);
            let (grown, seen) = (faults::grown(), faults::end());
            if !check(r.is_ok(), format!("{job:?} fails without a reason: {}", full(&r.err()))) {
                continue;
            }
            let all = if full_disk { grown } else { seen.calls };
            let start = Instant::now();
            for round in 0..if options().quick { 40 } else { 400 } {
                // with a password each takes a while
                if round >= if password.is_empty() { 8 } else { 3 } && enough(start, 0.25) {
                    break;
                }
                t.begin(job);
                let which = rng.below(all.max(1) as usize) as i64;
                let kind = if full_disk { "the disk is full from writing call" } else { "failing call" };
                begin_story(&format!("{before}; {job:?}, {kind} {which}"));
                begin_case();
                faults::begin(READ, if full_disk { Fault::None } else { Fault::Call(which) });
                faults::fill(full_disk.then_some(which));
                let r = catch_unwind(AssertUnwindSafe(|| t.run(job, &new_archive)));
                faults::fill(None);
                let seen = faults::end();
                end_case();
                note(seen.failed);
                let Ok(r) = r else {
                    check(false, "a panic gets out");
                    continue;
                };
                let done = r.as_ref().ok();
                let ends = match done {
                    Some(s) if s.skipped.is_empty() => "works all the same",
                    Some(_) => "leaves something out",
                    None => "gives up",
                };
                count(format!("{job:?}, {}: {ends}", if full_disk { "full" } else { "fails" }));
                t.look(job, done, "after the failure");
                t.nothing_left("after the failure");
                if round % 8 == 1 {
                    let r = t.run(job, &new_archive);
                    if check(r.is_ok(), format!("does not work when all is well again: {}", full(&r))) {
                        t.look(job, r.as_ref().ok(), "once more");
                        t.nothing_left("once more");
                    }
                }
            }
            check(files_in(&desk.more.join("new")) == t.new, "what was to be packed has been changed");
        }
    }
    // Without random numbers nothing can be locked, and nothing must be stored that only looks like it. ZIP files are locked by the library of the system, and Linux is asked in a way that cannot be led through here.
    if cfg!(windows) && !password.is_empty() && archive.ends_with(".furl") {
        for job in [Job::Create, Job::Add] {
            begin_story(&format!("{before}; {job:?}, no random numbers"));
            t.begin(job);
            faults::never_works("BCryptGenRandom");
            let r = t.run(job, &new_archive);
            faults::never_works("");
            // of its own kind an archive that is changed keeps what it has
            if check(r.is_err() || job == Job::Add, "it is said to be locked, but nobody had random numbers") {
                t.look(job, r.as_ref().ok(), "without random numbers");
                t.nothing_left("without random numbers");
            }
        }
    }
    clear(&desk.more);
    print_tally();
}

/// Calls that read or write only a part of what they are asked to, or are interrupted by a signal, as on network drives and with debuggers. And a disk that takes nothing any more and does not say why.
pub fn by_halves(desk: &Desk, rng: &mut Rng) {
    for (archive, password) in [("made.furl", ""), ("made.zip", ""), ("made.7z", ""), ("made.tar.gz", "")] {
        let Some((t, new_archive)) = set(desk, rng, archive, password) else { continue };
        let before = story();
        for (job, unmapped) in [Job::Create, Job::Add, Job::Extract].into_iter().flat_map(|j| [(j, true), (j, false)]) {
            let _unmapped = Unmapped::if_(unmapped);
            begin_story(&format!("{before}; {archive}, {job:?} by halves"));
            t.begin(job);
            begin_case();
            faults::by_halves(true, None);
            let r = t.run(job, &new_archive);
            let halves = faults::by_halves(false, None);
            end_case();
            count(format!("{job:?}: {}", if halves.shorter != 0 { "by halves" } else { "nothing was cut" }));
            check(halves.shorter != 0 || !unmapped, "no call did only a part, so this says nothing");
            if check(r.is_ok(), format!("{job:?} gives up: {}", full(&r))) {
                check(r.as_ref().unwrap().skipped.is_empty(), "something was left out");
                t.look(job, r.as_ref().ok(), "by halves");
                t.nothing_left("by halves");
            }
            for _ in 0..if halves.written == 0 { 0 } else { 3 } {
                let which = rng.below(halves.written as usize) as i64;
                begin_story(&format!("{before}; {archive}, {job:?}, writing call {which} takes nothing"));
                t.begin(job);
                begin_case();
                faults::by_halves(false, Some(which));
                let r = t.run(job, &new_archive);
                let seen = faults::by_halves(false, None);
                end_case();
                if seen.written > which {
                    let told = r.as_ref().map_or(true, |s| !s.skipped.is_empty());
                    check(told, "nobody was told that something could not be written");
                }
                t.look(job, r.as_ref().ok(), "a call that writes nothing");
                t.nothing_left("a call that writes nothing");
            }
        }
        clear(&desk.more);
    }
    print_tally();
}

/// A program that goes on for days, like the app: jobs that work, that somebody cancels and that fail, one after the other. Nothing may be left of any of them, neither memory nor open files, threads or files for the time being.
pub fn again_and_again(desk: &Desk, rng: &mut Rng) {
    for archive in ["made.furl", "made.zip"] {
        let Some((t, new_archive)) = set(desk, rng, archive, "") else { continue };
        let before = story();
        let run_all = |rng: &mut Rng| {
            for job in [Job::Create, Job::Add, Job::Extract] {
                for how in 0..4 {
                    t.begin(job);
                    begin_case();
                    let stop = StopToken::new();
                    match how {
                        0 => {}
                        // at any moment, that of a new thread included
                        1 | 2 => faults::begin(READ, Fault::Call(rng.below(60) as i64)),
                        _ => {
                            let (stop, after) = (stop.clone(), rng.below(4000) as u64);
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_micros(after));
                                stop.stop();
                            });
                        }
                    }
                    let r = catch_unwind(AssertUnwindSafe(|| t.run_until(job, &new_archive, &stop)));
                    faults::end();
                    end_case();
                    if let Ok(r) = check_no_panic(r) {
                        t.look(job, r.as_ref().ok(), "one of many");
                        count(format!(
                            "{}: {}",
                            ["as usual", "fails", "fails", "cancelled"][how],
                            if r.is_ok() { "works" } else { "ends" }
                        ));
                    }
                    t.nothing_left("one of many");
                }
            }
        };
        // what is only made once is there after that
        (0..3).for_each(|_| run_all(rng));
        let rest = || {
            // threads that have been told to end take a moment
            let begin = Instant::now();
            let mut least = handles_and_threads();
            while begin.elapsed().as_millis() < 300 {
                std::thread::sleep(std::time::Duration::from_millis(10));
                let (handles, threads) = handles_and_threads();
                least.0 = least.0.min(handles);
                if threads.len() < least.1.len() {
                    least.1 = threads;
                }
            }
            (least, usage().0)
        };
        let ((handles, threads), bytes) = rest();
        let rounds = if options().quick { 12 } else { 100 };
        begin_story(&format!("{before}; {archive}, {rounds} rounds"));
        (0..rounds).for_each(|_| run_all(rng));
        let ((handles_now, threads_now), bytes_now) = rest();
        begin_story(&format!("{before}; {archive}, after {rounds} rounds"));
        check(handles_now <= handles + 4, format!("{handles} open files and the like have become {handles_now}"));
        let more = threads_now.len() > threads.len() + 1;
        check(!more, format!("the threads {threads:?} have become {threads_now:?}"));
        check(bytes_now < bytes + (24 << 20), format!("{} MB have become {} MB", bytes >> 20, bytes_now >> 20));
        few_files_at_once(&t, &new_archive);
        t.begin(Job::Extract);
        let r = t.run(Job::Extract, &new_archive);
        if check(r.is_ok(), format!("does not work in the end: {}", full(&r))) {
            t.look(Job::Extract, r.as_ref().ok(), "in the end");
            check(files_in(&desk.out) == t.new, "in the end something is missing");
        }
        clear(&desk.more);
    }
    print_tally();
}
fn check_no_panic<T>(r: std::thread::Result<T>) -> std::result::Result<T, ()> {
    check(r.is_ok(), "a panic gets out");
    r.map_err(|_| ())
}
/// Linux lets a program have only so many open files. Whoever has too many fails, and works again as soon as others are closed.
fn few_files_at_once(t: &Table, new_archive: &Path) {
    let open = handles_and_threads().0 as u64;
    for more in [0, 1, 2, 3, 5, 8] {
        for job in [Job::Create, Job::Add, Job::Extract] {
            t.begin(job);
            let r = {
                let Some(_limit) = crate::system::FewFiles::at_most(open + more) else { return };
                catch_unwind(AssertUnwindSafe(|| t.run(job, new_archive)))
            };
            if let Ok(r) = check_no_panic(r) {
                t.look(job, r.as_ref().ok(), "with few files");
                t.nothing_left("with few files");
                count(format!("{more} more files: {}", if r.is_ok() { "works" } else { "ends" }));
            }
        }
    }
}
