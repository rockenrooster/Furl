//! Everything that happens to one archive takes place in here:
//!
//! ```text
//! box\a.furl  the archive      box\out  where it is extracted      box\cwd  the current folder, which stays empty
//! box\more    files for the tests, beside it
//! ```
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use furl_engine::archive::attributes::is_link;
use furl_engine::archive::io;
use furl_engine::archive::program::{MARK, archive_behind};
use furl_engine::base::hash::hash_bytes;
use furl_engine::*;
use furl_tests::system::Opened;
use furl_tests::{Quietly, Rng, change, input, open_with};

use crate::watch::{
    begin_case, check, clear, count, end_case, fail, full, judge, literal, names_in, note, options, save_file,
};

/// What has to come of an archive.
#[derive(Clone, Copy, Default)]
pub struct Expected {
    /// Must not be called good: by `open()` or else by `test()` and `extract()`.
    pub refused: bool,
    /// Must be read without complaint.
    pub good: bool,
    /// Use every function, not only some.
    pub all_steps: bool,
}

/// Treats all disks for a while like those where files must not be mapped into memory: reading and writing go other
/// ways.
pub struct Unmapped;
impl Unmapped {
    pub fn if_(really: bool) -> Self {
        if really {
            note("nothing mapped");
        }
        io::never_map(really);
        Self
    }
}
impl Drop for Unmapped {
    fn drop(&mut self) {
        io::never_map(false);
    }
}

pub struct Desk {
    root: PathBuf,
    /// The archive.
    pub archive: PathBuf,
    pub out: PathBuf,
    pub more: PathBuf,
}
impl Desk {
    pub fn new() -> Self {
        let root = literal(&options().folder).join("box");
        clear(&root); // an earlier run may have ended suddenly
        for sub in ["out", "cwd", "more"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        save_file(&root.join("more").join("added.txt"), &[b'x'; 5000]);
        std::env::set_current_dir(options().folder.join("box").join("cwd")).unwrap();
        Self { archive: root.join("a.furl"), out: root.join("out"), more: root.join("more"), root }
    }

    pub fn try_everything(&self, file: &[u8], password: &str, rng: &mut Rng, expected: Expected) {
        save_file(&self.archive, file);
        begin_case();
        self.use_it(password, rng, expected);
        end_case();
        clear(&self.out);
        // nothing beside the folder that was named, and nothing in the current one
        for name in names_in(&self.root) {
            let ours = ["a.furl", "out", "cwd", "more"].contains(&name.as_str());
            check(ours, format!("wrote {name:?} beside the folder"));
        }
        for name in names_in(&self.root.join("cwd")) {
            fail(format!("wrote {name:?} to the current folder"));
        }
    }

    fn use_it(&self, password: &str, rng: &mut Rng, expected: Expected) {
        let _unmapped = Unmapped::if_(rng.one_in(3));
        note("open");
        let a = match open_with(&self.archive, password) {
            Ok(a) => a,
            Err(e) => {
                count("open fails");
                note(&e);
                use Errc::*;
                let sensible =
                    matches!(e.code, Corrupt | NotAnArchive | UnsupportedVersion | PasswordRequired | WrongPassword);
                check(sensible, format!("open fails with {}", full(&e)));
                check(!expected.good, "a good archive is refused");
                return;
            }
        };
        count("open succeeds");
        let entries = a.entries();
        // what claims to be big is only looked at for a moment
        let big = a.info().bytes_unpacked > 300 << 20 || entries.len() > 20_000;
        let stop = StopToken::new();
        let give_up = if big {
            Some(Duration::from_secs(2))
        } else {
            rng.one_in(12).then(|| Duration::from_micros(rng.below(5000) as u64))
        };
        if let Some(after) = give_up {
            let stop = stop.clone();
            thread::spawn(move || {
                thread::sleep(after);
                stop.stop();
            });
        }
        note("test");
        let tested = a.test(NO_PROGRESS, &stop);
        judge("test", &tested);
        let good = tested.as_ref().is_ok_and(|r| r.skipped.is_empty());
        check(!(expected.refused && good), "test succeeds, though content is missing or wrong");
        check(good || !expected.good || code(&tested) == Some(Errc::Cancelled), "test fails for a good archive");
        if big {
            return;
        }

        let mut in_the_way = false; // files of the first time when extracting for the second
        if expected.all_steps || !rng.one_in(3) {
            self.extract(&*a, &[], rng, &stop, good, expected, false);
            in_the_way = rng.one_in(3);
            if !in_the_way {
                clear(&self.out);
            }
        }
        if entries.is_empty() {
            return;
        }
        let mut some = BTreeSet::new();
        for _ in 0..1 + rng.below(4) {
            some.insert(rng.below(entries.len()) as u32);
        }
        let which: Vec<u32> = some.iter().copied().collect();
        if expected.all_steps || !rng.one_in(3) {
            self.extract(&*a, &which, rng, &StopToken::new(), good, Expected::default(), in_the_way);
        }
        if expected.all_steps {
            some.extend(0..entries.len().min(10) as u32);
        }
        for e in some {
            if expected.all_steps || rng.one_in(3) {
                read(&*a, e as usize, rng, good);
            }
        }
        drop(a); // Windows does not replace files that are open
        if rng.one_in(8) {
            self.update(password, good, rng);
        }
    }

    fn extract(
        &self, a: &dyn Archive, which: &[u32], rng: &mut Rng, stop: &StopToken, good: bool, expected: Expected,
        in_the_way: bool,
    ) {
        let answers = Mutex::new(Rng::from(rng.number()));
        let ask =
            |_: &ConflictInfo| *answers.lock().unwrap().pick(&[Conflict::Replace, Conflict::Skip, Conflict::Rename]);
        let o = ExtractOptions {
            threads: options().threads,
            restore_attributes: rng.one_in(2),
            on_conflict: if rng.one_in(2) { Some(&ask) } else { None },
            ..Default::default()
        };
        note(if which.is_empty() { "extract" } else { "extract some" });
        let r = a.extract(which, &self.out, &o, NO_PROGRESS, stop);
        judge("extract", &r);
        let complete = r.as_ref().is_ok_and(|s| s.skipped.is_empty());
        check(!(expected.refused && complete), "extract succeeds, though content is missing or wrong");
        let cancelled = code(&r) == Some(Errc::Cancelled);
        check(r.is_ok() || !expected.good || cancelled, "extract fails for a good archive");
        check(!good || code(&r) != Some(Errc::Corrupt), "extract calls corrupt what the test did not");
        if let Ok(r) = r {
            self.compare(a, which, &r, in_the_way);
        }
    }

    /// What was extracted with success must be there and must be what the checksums say.
    fn compare(&self, a: &dyn Archive, which: &[u32], stats: &Stats, in_the_way: bool) {
        let entries = a.entries();
        let mut on = vec![which.is_empty(); entries.len()];
        for e in which {
            let e = *e as usize;
            on[e] = true;
            if entries[e].is_folder() {
                // "a" and "A" are one name for Windows, whatever they are
                let own = same_place(&entries[e].path) + "/";
                let belongs = |x: &Entry| (same_place(&x.path) + "/").starts_with(&own);
                on.iter_mut().zip(entries).filter(|x| belongs(x.1)).for_each(|x| *x.0 = true);
            }
        }
        let skipped: BTreeSet<String> = stats.skipped.iter().map(|s| plain(&s.path)).collect();
        // names that Windows keeps as they are and that nobody else has, not even as a folder or in a file from before
        let mut users = BTreeMap::<String, usize>::new();
        for (e, on) in entries.iter().zip(&on) {
            if !on && !in_the_way {
                continue;
            }
            let p = same_place(&e.path);
            for (k, _) in p.match_indices('/') {
                *users.entry(p[..k].into()).or_default() += 1;
            }
            *users.entry(p).or_default() += if e.is_folder() { 1 } else { 100 };
        }
        let _opened = Opened::whole(&self.out);
        let mut wanted = 0;
        let others_change = entries.iter().any(|e| !stays(&e.path));
        for (e, _) in entries.iter().zip(&on).filter(|(e, on)| **on && !e.is_folder()) {
            wanted += 1;
            // others may be called something with a line in it now
            if !stays(&e.path) || users[&same_place(&e.path)] != 100 || (others_change && e.path.contains('_')) {
                continue;
            }
            let p = io::local_path(&self.out, &e.path);
            if skipped.contains(&plain(&p)) {
                continue;
            }
            let there =
                if io::HAS_LINKS && is_link(e.attributes) { fs::read_link(&p).map(bytes_of) } else { fs::read(&p) };
            match there {
                Ok(data) => {
                    let what = "was extracted with success but is wrong";
                    check(matches(e, &data), format!("{:?} {what}", e.path));
                }
                Err(_) => fail(format!("{:?} was extracted with success but is not there", e.path)),
            }
        }
        check(in_the_way || files_below(&self.out) <= wanted, "more files than asked for");
    }

    fn update(&self, password: &str, good: bool, rng: &mut Rng) {
        let name = if rng.one_in(2) { "added.txt" } else { "new/folder/added.txt" };
        let mut u = UpdateRequest { add: vec![input(self.more.join("added.txt"), name)], ..Default::default() };
        if rng.one_in(2) {
            u.remove.push("docs".into());
        }
        let threads = options().threads;
        let o = CreateOptions { level: Level::Fast, threads, password: password.into(), ..Default::default() };
        note("update");
        let program = || -> Vec<u8> {
            let start =
                io::File::open(&self.archive).ok().and_then(|f| archive_behind(&f).ok()?).map_or(0, |b| b.start);
            let mut b = fs::read(&self.archive).unwrap_or_default();
            b.truncate(start as usize);
            // checksum and signature, which would be wrong, are taken out: here they lie in `handmade::program()`
            for place in [216..220, 296..304] {
                b.get_mut(place).unwrap_or_default().fill(0);
            }
            b
        };
        let before = program();
        let r = change(&self.archive, &u, &o);
        judge("update", &r);
        if r.is_err() {
            return;
        }
        // that of another version of Furl makes way for ours
        let is_ours = |b: &[u8]| b.windows(MARK.len()).any(|w| w == MARK.as_bytes());
        let after = program();
        let right = if before.is_empty() || is_ours(&before) { after == before } else { is_ours(&after) };
        check(!good || right, "the program in front of an archive has changed in an update");
        note("open after update");
        let again = open_with(&self.archive, password);
        if !check(again.is_ok(), "an archive cannot be opened after a successful update") || !good {
            return;
        }
        note("test after update");
        if let Err(e) = again.unwrap().check() {
            fail(format!("a good archive is damaged after an update: {}", full(&e)));
        }
    }
}

pub fn code<T>(r: &Result<T>) -> Option<Errc> {
    r.as_ref().err().map(|e| e.code)
}
/// To compare paths.
pub fn plain(p: &Path) -> String {
    let p = same_place(&p.to_string_lossy()).replace('/', "\\");
    p.strip_prefix(r"\\?\").map(Into::into).unwrap_or(p)
}
fn matches(e: &Entry, data: &[u8]) -> bool {
    data.len() as u64 == e.size && (data.is_empty() || hash_bytes(data) == e.checksum)
}
fn read(a: &dyn Archive, i: usize, rng: &mut Rng, good: bool) {
    let e = &a.entries()[i];
    if e.is_folder() {
        return;
    }
    note("read");
    let all = a.whole(i);
    judge("read", &all);
    check(all.is_ok() || !good, format!("read fails for {:?}, though the test succeeded", e.path));
    if let Ok(all) = &all {
        check(matches(e, all), format!("read returns something wrong for {:?}", e.path));
    }
    let limit = rng.number() % (e.size + 2);
    note("read a part");
    let part = a.read(i as u32, limit);
    judge("read a part", &part);
    let Ok(part) = part else { return };
    check(part.len() as u64 == e.size.min(limit), "read returns another size than asked for");
    if let Ok(all) = &all {
        check(all.starts_with(&part), "read returns another beginning than the whole");
    }
}
/// The same for paths that lead to the same file.
fn same_place(path: &str) -> String {
    if io::CASE_MATTERS { io::shown_path(path) } else { io::lower(path) }
}
fn bytes_of(target: PathBuf) -> Vec<u8> {
    target.into_os_string().into_encoded_bytes()
}
/// Whether the system keeps a name as it is.
fn stays(path: &str) -> bool {
    if io::CASE_MATTERS {
        return path.len() <= 3500 && path.split('/').all(|part| part.len() <= 255);
    }
    path.len() <= 30_000
        && io::lower(path).split('/').all(|part| {
            let stem = part.split('.').next().unwrap();
            let device = ["con", "prn", "aux", "nul", "com", "lpt"].iter().any(|bad| stem.starts_with(bad));
            part.encode_utf16().count() <= 255 && !part.ends_with(['.', ' ']) && !device
        })
}
pub fn files_below(folder: &Path) -> usize {
    let (mut folders, mut files) = (vec![folder.to_path_buf()], 0);
    while let Some(f) = folders.pop() {
        for e in fs::read_dir(f).into_iter().flatten().flatten() {
            match e.file_type() {
                Ok(t) if t.is_dir() => folders.push(e.path()),
                _ => files += 1,
            }
        }
    }
    files
}

/// A folder for files that get into archives. It is empty in the end.
pub struct Inputs(PathBuf);
impl Inputs {
    pub fn new(desk: &Desk) -> Self {
        let p = desk.more.join("in");
        fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Deref for Inputs {
    type Target = PathBuf;
    fn deref(&self) -> &PathBuf {
        &self.0
    }
}
impl Drop for Inputs {
    fn drop(&mut self) {
        clear(&self.0);
        _ = fs::remove_dir(&self.0);
    }
}
