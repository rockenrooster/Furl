//! Archives that keep versions of what is in them: whatever happens, every version comes back as it was.
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use furl_engine::archive::attributes::with_mark;
use furl_engine::archive::container::{Container, HEADER_SIZE};
use furl_engine::archive::crypto::Cipher;
use furl_engine::archive::group::PATIENCE;
use furl_engine::archive::index::{Group, Index, LATEST_VERSION, Repeat};
use furl_engine::archive::io::{self, BadDisk, Found, HAS_LINKS, IN_USE, never_map, pretend_bad, repair};
use furl_engine::archive::ledger::{Book, Edition, Ledger, PAGE, Scribe, Sheet, VERSIONS};
use furl_engine::archive::older::{Print, Prints, READ_AT_MOST, write_prints};
use furl_engine::archive::proven::SAVED;
use furl_engine::archive::versions::keeps_versions;
use furl_engine::base::bytes::ByteWriter;
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::pool::Pool;
use furl_engine::image::pretend_copies;
use furl_engine::*;
use furl_tests::elsewhere::{self, snapshot};
use furl_tests::system::{
    BrokenListing, add_peculiar_files, junction_to, keep_away_from, keep_the_beginning, link_to, never_mind,
    open_below, open_to_write, set_attributes, unchanged_since, when_listed, write_at,
};
use furl_tests::*;

#[path = "versions/histories.rs"]
mod histories;
#[path = "versions/on_another_pc.rs"]
mod on_another_pc;
#[path = "versions/recheck.rs"]
mod recheck;
#[path = "versions/unread.rs"]
mod unread;

/// One test at a time: some change how the engine goes about its work.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The times of files only move on in steps, which can take 16 milliseconds. What changes after this is newer than the last version for everybody.
fn a_moment_later() {
    std::thread::sleep(Duration::from_millis(20));
}
fn keep(archive: &Path, folder: &Path, options: &CreateOptions) -> Result<Stats> {
    snapshot(archive, &inputs_in(folder), options, NO_PROGRESS, &never())
}
fn drop_versions(archive: &Path, numbers: &[u32], options: &CreateOptions) -> Result<Stats> {
    forget(archive, numbers, options, NO_PROGRESS, &never())
}
fn open_at(archive: &Path, number: u32, password: &str) -> Result<Box<dyn Archive>> {
    open_version(archive, password, number, &never())
}
/// Whoever adds a version relies on it that every fingerprint says what lies there.
#[track_caller]
fn fingerprints_are_right(archive: &Path, password: &str, what: &str) {
    let (all, wrong) = fingerprints(archive, password).unwrap_or_else(|| panic!("{what}: no fingerprints"));
    assert!(wrong.is_empty(), "{what}: {} of {} fingerprints are wrong: {:?}", wrong.len(), all.len(), wrong[0]);
}
/// Unpacks a version and compares it with what was there then.
#[track_caller]
fn is_as_it_was(s: &Scratch, archive: &Path, number: u32, password: &str, tree: &Tree, what: &str) {
    let what = format!("{what}, version {number}");
    let a = good(open_at(archive, number, password), &what);
    assert_eq!(a.info().version, number, "{what}");
    good(a.check(), &what);
    let to = s.fresh();
    let r = good(a.extract_all(&to), &what);
    assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
    same(tree, &look(&to), &what);
    remove_all(&to).unwrap();
}

/// What a version notes of the attributes of a file, with its mark. None if this disk gives its files no lasting numbers.
fn marked(file: &Path) -> Option<u32> {
    let mut found = Found { source: file.into(), ..Default::default() };
    io::refresh_if_quick([&mut found].into_iter());
    (found.which != 0).then(|| with_mark(io::facts_of(file).unwrap().attributes, found.which))
}

/// A folder that somebody works in. Its files are old, or every one would be read again because it may have changed a moment ago.
struct Desk {
    folder: PathBuf,
    c: Content,
    time: u64,
}
const YEAR_2020: u64 = 132_223_104_000_000_000;
impl Desk {
    fn new(folder: PathBuf, name: &str) -> Self {
        fs::create_dir_all(&folder).unwrap();
        Self { folder, c: Content::new(name), time: YEAR_2020 }
    }
    fn write(&mut self, path: &Path, data: impl AsRef<[u8]>) {
        save(path, data);
        self.touch(path);
    }
    fn touch(&mut self, path: &Path) {
        self.time += 10_000_000 * 60;
        io::set_folder_times(path, self.time).unwrap();
    }
    fn files(&self) -> Vec<PathBuf> {
        files_in(&self.folder).keys().map(|name| self.folder.join(name)).collect()
    }
    fn new_path(&mut self) -> PathBuf {
        let folders = ["", "docs", "docs/deep/er", "Größe ünïcode", "src/a b c", "photos"];
        let ends = [".txt", ".cpp", ".dat", ".exe", "", ".zip"];
        let (folder, end) = (*self.c.rng.pick(&folders), *self.c.rng.pick(&ends));
        self.folder.join(folder).join(format!("file {}{end}", self.c.rng.below(1000)))
    }
    fn work(&mut self) -> String {
        let files = self.files();
        let old = if files.is_empty() { None } else { Some(self.c.rng.pick(&files).clone()) };
        let (how, new) = (self.c.rng.below(13), self.new_path());
        let name = |p: &Path| p.strip_prefix(&self.folder).unwrap().display().to_string();
        let (what, Some(old)) = (name(&new), old) else { return String::new() };
        let from = name(&old);
        match how {
            0 | 1 => {
                let size = if self.c.rng.one_in(6) { 3_000_000 } else { 1 + self.c.rng.size(300_000) };
                let data = self.c.any(size);
                self.write(&new, data);
                format!("{what} is new, {size} bytes")
            }
            2..=5 => {
                let mut data = load(&old);
                let kind = self.c.rng.below(4);
                for _ in 0..1 + self.c.rng.below(5) {
                    let at = self.c.rng.below(data.len() + 1);
                    let n = 1 + self.c.rng.size(2000);
                    let more = self.c.any(n);
                    match kind {
                        0 => drop(data.splice(at..at, more)),
                        1 => drop(data.drain(at..(at + n).min(data.len()))),
                        2 => data.iter_mut().skip(at).zip(more).for_each(|(a, b)| *a = b),
                        _ => data.extend(more),
                    }
                }
                self.write(&old, data);
                format!("{from} has changed ({kind})")
            }
            6 => {
                fs::remove_file(&old).unwrap();
                format!("{from} is gone")
            }
            7 | 8 => {
                fs::create_dir_all(new.parent().unwrap()).unwrap();
                fs::rename(&old, &new).unwrap(); // with its date
                format!("{from} is {what} now")
            }
            9 => {
                let data = load(&old);
                self.write(&new, data);
                format!("{what} is a copy of {from}")
            }
            10 => {
                self.touch(&old);
                format!("{from} has another date")
            }
            11 => {
                let mut data = load(&old);
                if !swap_unseen(&mut data, &mut self.c.rng) {
                    return String::new();
                }
                self.write(&old, data);
                format!("two numbers in {from} have changed places")
            }
            _ => {
                let other = load(self.c.rng.pick(&files));
                let data = [load(&old), other].concat();
                let stream = Packer::any(&mut self.c.rng).pack(&data, &mut self.c.rng);
                let wrap = *self.c.rng.pick(&Wrap::ALL);
                let packed = wrap.around(&stream, &data, &mut self.c.rng);
                self.write(&new, packed);
                format!("{what} has {from} and more, packed")
            }
        }
    }
    /// Folders have dates of their own, which change with what is in them.
    fn settle(&mut self) -> Tree {
        for (name, _) in look(&self.folder).iter().rev().filter(|(_, x)| x.folder) {
            io::set_folder_times(&self.folder.join(name), YEAR_2020).unwrap();
        }
        look(&self.folder)
    }
}

/// A folder changes and changes, some versions go, and all others are what they were.
fn live_with_it(name: &str, options: impl Fn(usize) -> CreateOptions, rounds: usize) {
    let s = Scratch::new(name);
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), name));
    some_files(&desk.folder, &mut desk.c, 25, 150_000);
    for p in desk.files() {
        desk.touch(&p);
    }
    let mut trees: BTreeMap<u32, Tree> = BTreeMap::new();
    let mut story = String::new();
    for round in 1..=rounds {
        let mut o = options(round);
        if round > 1 {
            for _ in 0..desk.c.rng.below(6) {
                story += &format!("; {}", desk.work());
            }
        }
        o.read_all = desk.c.rng.one_in(5);
        o.comment = if desk.c.rng.one_in(3) { format!("note {round}") } else { String::new() };
        story += &format!("; snapshot {round} at {:?}{}", o.level, if o.read_all { ", all read" } else { "" });
        let what = &format!("{name}{story}")[..];
        let tree = desk.settle();
        let r = good(keep(&archive, &desk.folder, &o), what);
        assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
        let v = r.version.unwrap();
        assert_eq!((v.number, &v.comment), (round as u32, &o.comment), "{what}");
        assert_eq!(r.bytes_packed, fs::metadata(&archive).unwrap().len(), "{what}");
        trees.insert(v.number, tree);
        if desk.c.rng.one_in(3) && trees.len() > 1 {
            let mut gone: Vec<u32> = trees.keys().copied().filter(|_| desk.c.rng.one_in(3)).collect();
            gone.truncate(trees.len() - 1);
            if !gone.is_empty() {
                story += &format!("; without {gone:?}");
                let before = fs::metadata(&archive).unwrap().len();
                let r = good(drop_versions(&archive, &gone, &o), &format!("{name}{story}"));
                // a list may have to be complete now that was told as a difference before
                assert!(r.bytes_packed <= before + 3000, "{story}: {before} bytes before, {} now", r.bytes_packed);
                assert_eq!(r.bytes_packed, fs::metadata(&archive).unwrap().len(), "{story}");
                gone.iter().for_each(|n| drop(trees.remove(n)));
            }
        }
        let what = &format!("{name}{story}")[..];
        let a = good(open_with(&archive, &o.password), what);
        let there: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
        assert!(there.iter().eq(trees.keys()), "{what}: {there:?}");
        good(a.check(), what);
        drop(a);
        fingerprints_are_right(&archive, &o.password, what);
        let some = *trees.keys().nth(desk.c.rng.below(trees.len())).unwrap();
        let last = *trees.keys().last().unwrap();
        for n in [some, last] {
            is_as_it_was(&s, &archive, n, &o.password, &trees[&n], what);
        }
        changes_are_right(&archive, &o.password, [some, last], &trees, what);
        if desk.c.rng.one_in(3) {
            story += &format!("; back to version {some}");
            let (a, now) = (good(open_at(&archive, some, &o.password), &story), files_in(&desk.folder));
            let r = good(a.extract_all(&desk.folder), &story);
            let wanted = contents_of(&trees[&some]);
            let same = wanted.iter().filter(|(name, data)| now.get(*name) == Some(*data)).count();
            assert_eq!((r.files as usize, r.unchanged as usize), (wanted.len(), same), "{story}");
            // what this version does not have stays where it is
            let expected: Files = now.into_iter().chain(wanted).collect();
            same_files(&files_in(&desk.folder), &expected, &story);
        }
    }
    let password = options(1).password;
    for (n, tree) in &trees {
        is_as_it_was(&s, &archive, *n, &password, tree, &format!("in the end, {name}{story}"));
    }
    // the last one alone takes about as much as if it was the first
    let last = *trees.keys().last().unwrap();
    let gone: Vec<u32> = trees.keys().copied().filter(|n| *n != last).collect();
    let o = CreateOptions { password, ..options(rounds) };
    if !gone.is_empty() {
        good(drop_versions(&archive, &gone, &o), "all but the last one");
    }
    is_as_it_was(&s, &archive, last, &o.password, &trees[&last], "alone");
    let fresh = s.join("fresh.furl");
    good(keep(&fresh, &desk.folder, &o), "fresh");
    let [size, best] = [&archive, &fresh].map(|p| fs::metadata(p).unwrap().len());
    // Many small groups cannot do as well as a few large ones, a little waste stays, and what is in packed files of earlier versions can be there
    // once more, if that is less than 64 KB or somebody has left it closed.
    let one_level = (1..=rounds).all(|round| options(round).level == o.level);
    assert!(!one_level || size < 2 * best + 5000, "{name}: {size} bytes are left of it, and {best} would do{story}");
}

/// Everything that `differences()` says about two versions, and nothing else, is different.
#[track_caller]
fn changes_are_right(archive: &Path, password: &str, versions: [u32; 2], trees: &BTreeMap<u32, Tree>, what: &str) {
    let what = format!("{what}, versions {versions:?}");
    let [old, new] = versions.map(|n| good(open_at(archive, n, password), &what));
    let [before, after] = versions.map(|n| contents_of(&trees[&n]));
    let names = |a: &Files, b: &Files| a.keys().filter(|x| !b.contains_key(*x)).cloned().collect::<BTreeSet<String>>();
    let (mut gone, mut added) = (names(&before, &after), names(&after, &before));
    let mut changed: BTreeSet<&String> =
        before.iter().filter(|(x, data)| after.get(*x).is_some_and(|now| now != *data)).map(|x| x.0).collect();
    let (mut lost, mut fresh) = (BTreeSet::new(), Vec::new());
    for d in good(differences(&*old, &*new, &never()), &what) {
        let of = |a: &dyn Archive, i: Option<u32>| i.map(|i| a.entries()[i as usize].clone());
        let (x, y) = (of(&*old, d.before), of(&*new, d.after));
        if x.iter().chain(&y).any(|e| e.is_folder()) {
            continue;
        }
        let (x, y) = (x.map_or(String::new(), |e| e.path), y.map_or(String::new(), |e| e.path));
        let is_right = match d.change {
            Change::Changed => x == y && changed.remove(&x),
            Change::Moved => gone.remove(&x) && added.remove(&y) && before[&x] == after[&y] && !after[&y].is_empty(),
            Change::Gone => {
                lost.insert(&before[&x]);
                gone.remove(&x)
            }
            Change::New => {
                fresh.push(y.clone());
                added.remove(&y)
            }
        };
        assert!(is_right, "{what}: {:?} {x} {y}", d.change);
    }
    assert!(gone.is_empty() && added.is_empty() && changed.is_empty(), "{what}: {gone:?} {added:?} {changed:?}");
    let moved = fresh.iter().find(|y| !after[*y].is_empty() && lost.contains(&after[*y]));
    assert!(moved.is_none(), "{what}: {moved:?} is only called differently now");
}
#[test]
fn versions_at_the_usual_level() {
    let _alone = alone();
    live_with_it("usual", |_| at_level(Level::Balanced), or_long(14, 80));
}
#[test]
fn versions_in_small_groups() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    live_with_it("groups", |_| at_level(Level::Balanced), or_long(14, 80));
}
#[test]
fn versions_with_a_password() {
    let _alone = alone();
    let _small = SmallGroups::of(2);
    let options = |_| CreateOptions { password: "pass wörd".into(), ..at_level(Level::Fast) };
    live_with_it("locked", options, or_long(10, 60));
}
#[test]
fn versions_at_all_levels() {
    let _alone = alone();
    live_with_it("levels", |round| at_level(Level::ALL[round % Level::ALL.len()]), or_long(12, 60));
}
#[test]
fn versions_without_mappings() {
    let _alone = alone();
    PATIENCE.text.store(0, Relaxed);
    PATIENCE.file.store(0, Relaxed);
    PATIENCE.few.store(0, Relaxed);
    PATIENCE.folder.store(0, Relaxed);
    never_map(true);
    live_with_it("unmapped", |_| at_level(Level::Balanced), or_long(8, 40));
    never_map(false);
    PATIENCE.file.store(48 << 10, Relaxed);
    PATIENCE.few.store(8 << 20, Relaxed);
    PATIENCE.folder.store(2 << 20, Relaxed);
    PATIENCE.text.store(64 << 20, Relaxed);
}

/// Large files: only what is new in them goes into the archive, also when they have moved, and when a part of them has.
#[test]
fn large_files() {
    let _alone = alone();
    let s = Scratch::new("large");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "large"));
    let o = at_level(Level::Balanced);
    let mut data = desk.c.make(Kind::Random, 12 << 20);
    let mut trees = Vec::new();
    let mut added = |desk: &mut Desk, what: &str| {
        trees.push(desk.settle());
        let r = good(keep(&archive, &desk.folder, &o), what);
        assert_eq!(r.bytes_packed, fs::metadata(&archive).unwrap().len());
        r.version.unwrap().added
    };
    let big = desk.folder.join("big.bin");
    desk.write(&big, &data);
    assert!(added(&mut desk, "first") > 12 << 20);
    for i in 0..10 {
        data[i << 20 | 12_345..][..100].fill(i as u8);
    }
    desk.write(&big, &data);
    let n = added(&mut desk, "ten changes");
    assert!(n < 12_000, "ten changes take {n} bytes");
    data.splice(0..0, *b"something in front");
    desk.write(&big, &data);
    let n = added(&mut desk, "something in front");
    assert!(n < 12_000, "eighteen bytes in front take {n}");
    fs::rename(&big, desk.folder.join("moved.bin")).unwrap();
    let n = added(&mut desk, "moved");
    assert!(n < 2000, "another name takes {n} bytes");
    let half = [&data[5 << 20..], &data[..3 << 20]].concat();
    desk.write(&desk.folder.join("parts.bin"), half);
    let n = added(&mut desk, "parts of it in another file");
    assert!(n < 60_000, "a file made of parts takes {n} bytes");
    let all = [&data[..], &data].concat();
    desk.write(&desk.folder.join("twice.bin"), all);
    let n = added(&mut desk, "all of it twice in another file");
    assert!(n < 60_000, "a file that has another one twice takes {n} bytes");
    for (i, tree) in trees.iter().enumerate() {
        is_as_it_was(&s, &archive, i as u32 + 1, "", tree, "large files");
    }
}

/// All of an older file in disorder, with something new in between.
fn put_together(c: &mut Content, old: &[u8]) -> Vec<u8> {
    let (mut parts, mut rest) = (Vec::new(), old);
    while !rest.is_empty() {
        let n = (200 + c.rng.below(60_000)).min(rest.len());
        parts.push(rest.split_off(..n).unwrap());
    }
    c.rng.shuffle(&mut parts);
    let mut out = Vec::new();
    for part in parts {
        let new = c.rng.below(3000);
        out.extend(part);
        out.extend(c.make(Kind::Random, new));
    }
    out
}
/// Six small changes, but not where the same thing comes over and over, nor in the megabyte in front of that. It is cut into pieces of a megabyte from the last border on, and if that one moves, nothing is known for miles.
fn change_a_little(c: &mut Content, data: &mut [u8]) {
    let is_usual = |x: &[u8]| x.iter().collect::<BTreeSet<_>>().len() > 12;
    for _ in 0..6 {
        let at = loop {
            let at = c.rng.below(data.len() - 100);
            let behind = &data[at..data.len().min(at + (1 << 20) + 200)];
            if behind.chunks_exact(100).step_by(50).all(is_usual) {
                break at;
            }
        };
        data[at..at + 100].copy_from_slice(&c.make(Kind::Random, 100));
    }
}
/// Fingerprints of an archive, as somebody finds them who adds a version.
struct Remembered {
    ledger: Ledger,
    prints: Prints,
    /// What its groups are, wherever they lie in the file, and what stands on the sheets with fingerprints.
    state: (Vec<u8>, Vec<Vec<u8>>),
}
impl Remembered {
    fn of(archive: &Path, password: &str) -> Self {
        let c = Container::open(archive, password, &never()).unwrap_or_else(|_| panic!("open"));
        let ledger = c.book.as_ref().unwrap().ledger.clone();
        let groups: Vec<Group> = c.index.groups.iter().map(|g| Group { at: PAGE as u64, ..g.copy() }).collect();
        let mut w = ByteWriter::new();
        Index::write_groups(&groups, &mut w, LATEST_VERSION);
        let sheets = ledger.prints.iter().chain(&ledger.scattered).map(|x| c.read_sheet(x).unwrap_or_default());
        let state = (w.into_data(), sheets.collect());
        Self { prints: Prints::load(&c).unwrap_or_else(|_| panic!("fingerprints")), ledger, state }
    }
    /// How much of a file nobody has to look for in the archive, in thousandths.
    fn of_file(&self, file: &[u8]) -> usize {
        self.prints.known_of(file) * 1000 / file.len()
    }
}
/// A large file that is made of parts of older ones, one thing over and over, and zeros. The archive remembers all of it, so that the next version is there about as quickly as somebody can read the file. That
/// stays so when older versions go. An older Furl leaves out the list for pieces that lie apart, and it can be damaged: then the next version takes longer, but it is right, and after that all of it is known again.
#[test]
fn large_files_made_of_others() {
    let _alone = alone();
    let mut states = Vec::new();
    for (level, password, threads) in
        [(Level::Balanced, "", 1), (Level::Balanced, "", 8), (Level::Fast, "secret", 2), (Level::Maximum, "", 3)]
    {
        let s = Scratch::new("made-of-others");
        let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "made-of-others"));
        let o = CreateOptions { password: password.into(), threads, ..at_level(level) };
        let all = format!("{level:?}, {threads} threads");
        let mut trees: BTreeMap<u32, Tree> = BTreeMap::new();
        let added = |desk: &mut Desk, trees: &mut BTreeMap<u32, Tree>, what: &str| {
            let tree = desk.settle();
            let v = good(keep(&archive, &desk.folder, &o), &format!("{all}: {what}")).version.unwrap();
            trees.insert(v.number, tree);
            fingerprints_are_right(&archive, password, &format!("{all}: {what}"));
            v.added
        };
        let remembered = || Remembered::of(&archive, password);
        let (old, image) = (desk.folder.join("old.bin"), desk.folder.join("disk.img"));
        let first = [desk.c.make(Kind::Random, 2 << 20), desk.c.make(Kind::Text, 1 << 20)].concat();
        desk.write(&old, &first);
        added(&mut desk, &mut trees, "the older one");
        fs::remove_file(&old).unwrap();
        let parts = put_together(&mut desk.c, &first);
        let (again, zeros) = (b"the same once more. ".repeat(110_000), vec![0; (1 << 20) + 5]);
        let mut data = [&parts[..1 << 21], &again, &parts[1 << 21..5 << 19], &zeros, &parts[5 << 19..]].concat();
        desk.write(&image, &data);
        added(&mut desk, &mut trees, "made of it");
        let now = remembered();
        assert!(!now.ledger.scattered.is_empty(), "{all}: nothing lies apart, so this says nothing");
        assert_eq!(now.of_file(&data), 1000, "{all}: made of it");
        desk.touch(&image);
        let n = added(&mut desk, &mut trees, "another date");
        assert!(n < 1000, "{all}: another date takes {n} bytes");
        assert_eq!(remembered().state.1, now.state.1, "{all}: something is remembered twice");

        // some changes, something in front, and a part of it somewhere else
        change_a_little(&mut desk.c, &mut data);
        data.splice(0..0, *b"something in front");
        data.rotate_left(1_500_000);
        desk.write(&image, &data);
        let n = added(&mut desk, &mut trees, "some changes");
        assert!(n < 20_000, "{all}: some changes take {n} bytes");
        assert_eq!(remembered().of_file(&data), 1000, "{all}: some changes");
        // Under another name, nobody can say what file it was. So what lies beside the pieces that are known has to tell what the changed ones were.
        change_a_little(&mut desk.c, &mut data);
        fs::remove_file(&image).unwrap();
        let image = desk.folder.join("another name.img");
        desk.write(&image, &data);
        let n = added(&mut desk, &mut trees, "changes and another name");
        // Both neighbours can have been stored somewhere else first, where others lie beside them. Then a piece comes into the archive once more, which some other contents show.
        let most = if seed() == 1 { 20_000 } else { 600_000 };
        assert!(n < most, "{all}: changes and another name take {n} bytes");
        let drop_some = |trees: &mut BTreeMap<u32, Tree>, gone: &[u32]| {
            good(drop_versions(&archive, gone, &o), &format!("{all}: without {gone:?}"));
            gone.iter().for_each(|n| drop(trees.remove(n)));
            fingerprints_are_right(&archive, password, &format!("{all}: without {gone:?}"));
        };
        // the last version has its copies from where the parts are, and does not need those of the first ones any more
        drop_some(&mut trees, &[1, 2, 3, 4]);
        let known = remembered().of_file(&data);
        // a piece that lacks more than a few bytes then does not stay for its fingerprint
        assert!(known > 900, "{all}: older versions are gone, and only {known} of 1000 are known");
        states.push((level, remembered().state));
        if threads == 8 {
            continue;
        }

        // As an older Furl leaves it, with damage, and with nonsense. All else is there, so that hardly anything is stored once more.
        let with = |ledger: &Ledger, scattered: Vec<Sheet>| {
            let mut b = load(&archive);
            let header: [u8; HEADER_SIZE] = *b.first_chunk().unwrap();
            let page = Ledger { scattered, ..ledger.clone() }.page(&header, key_of(&header, password).as_ref());
            b[ledger.place() as usize..][..PAGE].copy_from_slice(&page.unwrap_or_else(|_| panic!("a page")));
            save(&archive, b);
        };
        let away = |ledger: &Ledger| with(ledger, Vec::new());
        let beyond = |ledger: &Ledger| with(ledger, vec![Sheet { at: ledger.end - 1, ..ledger.scattered[0] }]);
        let twice = |ledger: &Ledger| with(ledger, vec![Sheet { at: 3 * PAGE as u64 + 5, ..ledger.scattered[0] }]);
        let damage = |ledger: &Ledger| {
            let mut b = load(&archive);
            ledger.scattered.iter().for_each(|x| b[(x.at + x.size / 2) as usize] ^= 1);
            save(&archive, b);
        };
        let ways: [(&str, &dyn Fn(&Ledger)); 4] = [
            ("without the list", &away),
            ("with a damaged list", &damage),
            ("with a list beyond the end", &beyond),
            ("with a list where something else is", &twice),
        ];
        for (what, change) in ways.into_iter().take(if level == Level::Balanced { 4 } else { 2 }) {
            change(&remembered().ledger);
            let known = remembered().of_file(&data);
            assert!((100..900).contains(&known), "{all}, {what}: {known} of 1000 are known");
            for (n, tree) in &trees {
                is_as_it_was(&s, &archive, *n, password, tree, &format!("{all}, {what}"));
            }
            // a file with nothing but another date stays where it is
            data[5 << 20..][..50].fill(b'x');
            data.truncate(data.len() - 1000);
            desk.write(&image, &data);
            let n = added(&mut desk, &mut trees, what);
            assert!(n < 30_000, "{all}, {what}: two changes take {n} bytes");
            assert_eq!(remembered().of_file(&data), 1000, "{all}, {what}, and one more");
        }
        let first = *trees.keys().next().unwrap();
        damage(&remembered().ledger);
        drop_some(&mut trees, &[first]);
        assert!(remembered().ledger.scattered.is_empty(), "{all}: what is damaged stays in the list");
        for (n, tree) in &trees {
            is_as_it_was(&s, &archive, *n, password, tree, &format!("{all}, in the end"));
        }
    }
    assert!(states[0] == states[1], "one thread makes something else than eight");
}

/// What has the same size and date is not even opened. What cannot be opened stays as it was, and somebody says so.
#[test]
fn only_what_has_changed_is_read() {
    let _alone = alone();
    let s = Scratch::new("locked files");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "locked files"));
    let o = at_level(Level::Balanced);
    let [a, b, c] = ["a.txt", "b.txt", "deep/c.txt"].map(|n| desk.folder.join(n));
    for p in [&a, &b, &c] {
        let text = desk.c.make(Kind::Text, 5000);
        desk.write(p, text);
    }
    let first = desk.settle();
    good(keep(&archive, &desk.folder, &o), "first");
    if keep_away_from(&a).is_none() {
        return println!("nothing keeps others from a file here");
    }
    let nobody = |p: &Path| keep_away_from(p).unwrap();
    {
        let _locked = [nobody(&a), nobody(&b), nobody(&c)];
        let r = good(keep(&archive, &desk.folder, &o), "nothing has changed");
        let v = r.version.unwrap();
        assert!(r.skipped.is_empty() && (v.read, v.files, v.left_out) == (0, 3, 0) && v.added < 100, "{v:?}");
        let r =
            good(keep(&archive, &desk.folder, &CreateOptions { read_all: true, ..o.clone() }), "all are to be read");
        assert_eq!((r.skipped.len(), r.version.unwrap().left_out), (3, 3));
    }
    is_as_it_was(&s, &archive, 3, "", &first, "what cannot be read is as it was");
    let text = desk.c.make(Kind::Text, 6000);
    desk.write(&b, text);
    let mut expected = desk.settle();
    expected.insert("b.txt".into(), first["b.txt"].clone());
    {
        let _locked = nobody(&b);
        let r = good(keep(&archive, &desk.folder, &o), "one that is locked has changed");
        assert_eq!((r.skipped.len(), r.version.unwrap().files), (1, 3));
        fails(
            keep(&archive, &desk.folder, &CreateOptions { skip_unreadable: false, ..o.clone() }),
            Errc::AccessDenied,
            "not without it",
        );
    }
    is_as_it_was(&s, &archive, 4, "", &expected, "the old content of a locked file");
    let tree = desk.settle();
    good(keep(&archive, &desk.folder, &o), "now it can be read");
    is_as_it_was(&s, &archive, 5, "", &tree, "now it can be read");
    // a change that neither size nor date tell of, but the system knows that there was one
    let (mut data, time) = (load(&a), look(&desk.folder)["a.txt"].modified);
    data[100] ^= 1;
    a_moment_later();
    save(&a, &data);
    io::set_folder_times(&a, time).unwrap();
    assert_eq!(good(keep(&archive, &desk.folder, &o), "in secret").version.unwrap().read, data.len() as u64);
    is_as_it_was(&s, &archive, 6, "", &desk.settle(), "what was changed in secret");
    let r = good(keep(&archive, &desk.folder, &CreateOptions { read_all: true, ..o }), "all read");
    assert!(r.version.unwrap().read > 10_000);
    is_as_it_was(&s, &archive, 7, "", &desk.settle(), "all read");
}

/// Files that have changed while a snapshot was made have a date that says nothing.
/// Files with another date that have not changed are not stored again. Nobody may copy from the places that they had in memory, not even a byte
/// that happens to be the same.
#[test]
fn beside_files_that_stay() {
    let _alone = alone();
    let s = Scratch::new("beside");
    for level in [Level::Fast, Level::Balanced, Level::Maximum, Level::Ultra] {
        let (archive, what) = (s.join(format!("{level:?}.furl")), format!("{level:?}"));
        let mut desk = Desk::new(s.join(format!("{level:?}")), "beside");
        let [a, b, c] = ["a.dat", "b.dat", "c.dat"].map(|n| desk.folder.join(n));
        // with the byte before it that is a multiple of 16, as copies are cut to
        let (part, mut stays) = (desk.c.make(Kind::Random, 19_999), desk.c.make(Kind::Random, 30_000));
        // what stands before and behind the part is the same in both places
        (stays[0], stays[29_999]) = (b'x', b'x');
        for (path, data) in [(&a, &stays), (&b, &part[..100].to_vec()), (&c, &stays)] {
            desk.write(path, data);
        }
        let mut trees = vec![desk.settle()];
        good(keep(&archive, &desk.folder, &at_level(level)), &what);
        [&a, &c].into_iter().for_each(|x| desk.touch(x));
        desk.write(&b, [&part[..], b"x", &part].concat());
        trees.push(desk.settle());
        let added = good(keep(&archive, &desk.folder, &at_level(level)), &what).bytes_packed;
        assert!(added < 100_000, "{what}: {added} bytes, so nothing was left out");
        for (n, tree) in trees.iter().enumerate() {
            is_as_it_was(&s, &archive, n as u32 + 1, "", tree, &what);
        }
    }
}
/// What a folder says about its files can be older than they are: a file was written through another of its names, or by a program that still has it open. It has changed all the same.
#[test]
fn files_that_look_as_before() {
    let _alone = alone();
    for old in ["", "old", "the same size"] {
        for still_open in [false, true] {
            let what = format!("{old:?}, still open: {still_open}");
            let s = Scratch::new("look-as-before");
            let (one, other, archive) = (s.join("in/one"), s.join("other"), s.join("v.furl"));
            save(&one, old);
            save(s.join("in/stays"), "stays");
            for name in ["in/one", "in/stays"] {
                io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
            }
            fs::hard_link(&one, &other).unwrap();
            let shot = |read| {
                // the folder is what is named: a file that is named itself has always been asked
                let r = snapshot(&archive, &[s.join("in").into()], &at_level(Level::Fast), NO_PROGRESS, &never());
                let r = good(r, &what);
                assert_eq!((r.version.unwrap().read, r.skipped.len()), (read, 0), "{what}: bytes read");
                let to = s.fresh();
                good(good(open_with(&archive, ""), &what).extract_all(&to), &what);
                files_in(&to)
            };
            shot(old.len() as u64 + 5);
            shot(0);
            let new = if old.len() > 3 { "another text!" } else { "written through another name" };
            let file = open_to_write(if still_open { &one } else { &other }, false, false).unwrap();
            write_at(&file, 0, new.as_bytes());
            let file = Some(file).filter(|_| still_open);
            same_files(&shot(new.len() as u64), &files([("in/one", new), ("in/stays", "stays")]), &what);
            drop(file);
        }
    }
}
#[test]
fn files_of_this_moment() {
    let _alone = alone();
    let s = Scratch::new("moment");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    save(folder.join("x"), "one");
    date(&folder.join("x"), false);
    let time = look(&folder)["x"].modified;
    good(keep(&archive, &folder, &at_level(Level::Fast)), "first");
    save(folder.join("x"), "two");
    io::set_folder_times(&folder.join("x"), time).unwrap(); // as on a disk that counts in steps of two seconds
    good(keep(&archive, &folder, &at_level(Level::Fast)), "second");
    assert_eq!(good(good(open_with(&archive, ""), "open").whole(0), "read"), b"two");
}

/// An ordinary archive that gets a snapshot keeps versions from then on, and what it had is the first one.
#[test]
fn ordinary_archives_begin_to_keep_versions() {
    let _alone = alone();
    for (round, password) in ["", "secret"].into_iter().enumerate() {
        let _small = (round == 1).then(|| SmallGroups::of(1));
        let s = Scratch::new("ordinary");
        let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "ordinary"));
        some_files(&desk.folder, &mut desk.c, 20, 200_000);
        for p in desk.files() {
            desk.touch(&p);
        }
        let o = CreateOptions { password: password.into(), comment: "the old one".into(), ..at_level(Level::Balanced) };
        let first = desk.settle();
        good(pack(&archive, &desk.folder, &o), "an ordinary one");
        let size = fs::metadata(&archive).unwrap().len();
        assert!(good(open_with(&archive, password), "open").info().versions.is_empty());
        fails(open_at(&archive, 1, password), Errc::InvalidArgument, "it has no versions yet");
        fails(drop_versions(&archive, &[1], &o), Errc::InvalidArgument, "nor can they go");
        if !password.is_empty() {
            let wrong = CreateOptions { password: "wrong".into(), ..o.clone() };
            fails(keep(&archive, &desk.folder, &wrong), Errc::WrongPassword, "wrong password");
        }
        for _ in 0..5 {
            desk.work();
        }
        let second = desk.settle();
        let r =
            good(keep(&archive, &desk.folder, &CreateOptions { comment: String::new(), ..o.clone() }), "a snapshot");
        assert_eq!(r.version.as_ref().unwrap().number, 2);
        assert!(r.bytes_packed < size + 3_600_000, "{} bytes, and there were {size}", r.bytes_packed);
        is_as_it_was(&s, &archive, 1, password, &first, "what it had");
        is_as_it_was(&s, &archive, 2, password, &second, "what is new");
        let a = good(open_with(&archive, password), "open");
        assert_eq!(a.info().versions[0].comment, "the old one");
        assert!(a.info().comment.is_empty() && a.info().encrypted != password.is_empty());
    }
}

/// Contents can change without another size or checksum, see `lookalikes()`. Every version has its own, whoever goes back to one gets it, and what has changed is told. The same contents are the same wherever they lie in the archive.
#[test]
fn contents_that_only_look_unchanged() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("look-unchanged"), Content::new("look-unchanged"));
    let all = lookalikes(&mut c);
    let text = c.make(Kind::Text, 100_000);
    let docs = Packer::any(&mut c.rng).pack(&text, &mut c.rng);
    for level in [Level::Fast, Level::Balanced, Level::Maximum] {
        let archive = s.join(format!("{level:?}.furl"));
        let mut desk = Desk::new(s.join(format!("{level:?}")), "look-unchanged");
        let folder = desk.folder.clone();
        // files that nobody touches, and copies of them: large, small, tiny and with something packed in them
        for (name, data) in
            [("text.txt", &text[..]), ("small.txt", &text[..900]), ("tiny.txt", &text[..20]), ("packed.gz", &docs)]
        {
            desk.write(&folder.join("stay").join(name), data);
            desk.write(&folder.join("copies").join(name), data);
        }
        desk.write(&folder.join("stay/empty.txt"), "");
        let mut trees = Vec::new();
        for k in 0..4 {
            for x in &all {
                desk.write(&folder.join(x.name), if k % 2 == 0 { &x.first } else { &x.second });
            }
            if k == 3 {
                fs::rename(folder.join("copies"), folder.join("moved")).unwrap();
            }
            trees.push(desk.settle());
            good(keep(&archive, &folder, &at_level(level)), "a version");
        }
        for (k, tree) in trees.iter().enumerate() {
            is_as_it_was(&s, &archive, k as u32 + 1, "", tree, &format!("{level:?}"));
        }
        let changes = |a: u32, b: u32| {
            let (before, after) = (open_at(&archive, a, "").unwrap(), open_at(&archive, b, "").unwrap());
            let path =
                |a: &dyn Archive, i: Option<u32>| i.map_or(String::new(), |i| a.entries()[i as usize].path.clone());
            let say =
                |d: &Difference| format!("{:?} {}>{}", d.change, path(&*before, d.before), path(&*after, d.after));
            let all = good(differences(&*before, &*after, &never()), "the differences");
            all.iter().map(say).collect::<BTreeSet<_>>()
        };
        let changed: BTreeSet<String> = all.iter().map(|x| format!("Changed {0}>{0}", x.name)).collect();
        let names = ["text.txt", "small.txt", "tiny.txt", "packed.gz"];
        let moved: BTreeSet<String> = names.iter().map(|x| format!("Moved copies/{x}>moved/{x}")).collect();
        assert_eq!(changes(1, 2), changed, "{level:?}");
        assert_eq!(changes(1, 3), BTreeSet::new(), "{level:?}: as before");
        assert_eq!(changes(3, 4), changed.union(&moved).cloned().collect(), "{level:?}");
        assert_eq!(changes(2, 4), moved, "{level:?}");
        // back to an earlier one, over what is there
        for k in [0, 1, 2] {
            let a = good(open_at(&archive, k + 1, ""), "open");
            let r = good(a.extract_all(&folder), "go back");
            assert!(r.skipped.is_empty(), "{level:?}: {:?}", r.skipped);
            // the copies have been moved away, and come back the first time
            let same = if k == 0 { 5 } else { 9 };
            assert_eq!(r.unchanged, same, "{level:?}, version {}", k + 1);
            if k == 0 {
                remove_all(&folder.join("moved")).unwrap();
            }
            same_files(&files_in(&folder), &contents_of(&trees[k as usize]), &format!("{level:?}, version {}", k + 1));
        }
    }
}
fn contents_of(tree: &Tree) -> Files {
    tree.iter().filter(|(_, x)| !x.folder).map(|(name, x)| (name.clone(), x.data.clone())).collect()
}

/// Who adds something to such an archive or takes something out makes another version.
#[test]
fn changes_are_versions() {
    let _alone = alone();
    let s = Scratch::new("changes");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "changes"));
    let o = at_level(Level::Balanced);
    some_files(&desk.folder, &mut desk.c, 15, 50_000);
    let first = desk.settle();
    good(keep(&archive, &desk.folder, &o), "first");
    save(s.join("more.txt"), "more");
    let u = UpdateRequest { add: vec![s.join("more.txt").into()], comment: Some("more".into()), ..Default::default() };
    let r = good(change(&archive, &u, &o), "add");
    assert_eq!((r.version.unwrap().number, r.files), (2, first.values().filter(|x| !x.folder).count() as u32 + 1));
    let gone = first.keys().find(|n| first[*n].folder).unwrap().clone();
    let u = UpdateRequest { remove: vec![gone.clone()], ..Default::default() };
    good(change(&archive, &u, &o), "remove");
    is_as_it_was(&s, &archive, 1, "", &first, "before");
    let mut expected: Files =
        first.iter().filter(|(_, x)| !x.folder).map(|(n, x)| (n.clone(), x.data.clone())).collect();
    expected.insert("more.txt".into(), b"more".to_vec());
    let have = |n: u32| {
        let to = s.fresh();
        good(good(open_at(&archive, n, ""), "open").extract_all(&to), "extract");
        files_in(&to)
    };
    same_files(&have(2), &expected, "with more");
    expected.retain(|n, _| !n.starts_with(&format!("{gone}/")));
    same_files(&have(3), &expected, "without a folder");
}

/// What such an archive cannot be, and what nobody can do with it.
#[test]
fn what_does_not_work() {
    let _alone = alone();
    let s = Scratch::new("wrong");
    let folder = s.join("in");
    save(folder.join("x.txt"), "x");
    let o = at_level(Level::Fast);
    for name in ["a.zip", "a.7z", "a.tar.gz", "a.furl.exe", "a.rar"] {
        fails(keep(&s.join(name), &folder, &o), Errc::InvalidArgument, name);
        assert!(!s.join(name).exists());
    }
    good(pack(s.join("a.zip"), &folder, &o), "a ZIP file");
    let before = load(s.join("a.zip"));
    fails(keep(&s.join("a.zip"), &folder, &o), Errc::InvalidArgument, "a ZIP file");
    assert!(load(s.join("a.zip")) == before);
    let archive = s.join("a.furl");
    fails(snapshot(&archive, &[], &o, NO_PROGRESS, &never()), Errc::InvalidArgument, "of nothing");
    fails(drop_versions(&archive, &[1], &o), Errc::NotFound, "no archive");
    for _ in 0..3 {
        good(keep(&archive, &folder, &o), "make");
    }
    let before = load(&archive);
    for (numbers, what) in [(&[4][..], "it does not have that one"), (&[1, 2, 3], "all of them"), (&[0], "no number")] {
        fails(drop_versions(&archive, numbers, &o), Errc::InvalidArgument, what);
        assert!(load(&archive) == before, "{what}");
    }
    fails(open_at(&archive, 4, ""), Errc::InvalidArgument, "it does not have that one");
    good(drop_versions(&archive, &[2], &o), "forget");
    good(keep(&archive, &folder, &o), "another one");
    let a = good(open_with(&archive, ""), "open");
    let numbers: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
    assert_eq!(numbers, [1, 3, 4], "a number never comes back");
    // nothing moves under somebody who is reading
    fails(drop_versions(&archive, &[1], &o), Errc::AccessDenied, "somebody has it open");
    good(keep(&archive, &folder, &o), "but another version can come");
    good(a.check(), "and nobody notices");
    // cancelled before it has begun
    let stop = StopToken::new();
    stop.stop();
    let before = load(&archive);
    let r = snapshot(&archive, &inputs_in(&folder), &o, NO_PROGRESS, &stop);
    fails(r, Errc::Cancelled, "cancelled");
    assert!(load(&archive) == before);
}

/// Whoever makes or deletes a version can be paused at any moment.
#[test]
fn pausing() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("pause-versions"), Content::new("pause-versions"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let _small = SmallGroups::of(2);
    let o = at_level(Level::Balanced);
    some_files(&folder, &mut c, 30, 400_000);
    let mut was = BTreeMap::new();
    for number in 1..=5 {
        save(folder.join(format!("new {number}")), c.make(Kind::Text, 900_000));
        save(folder.join("changes"), c.make(Kind::Mixed, 700_000));
        was.insert(number, files_in(&folder));
        let make = |stop: &StopToken| snapshot(&archive, &inputs_in(&folder), &o, NO_PROGRESS, stop);
        good(with_pauses(make).0, "a version with pauses");
    }
    for gone in [&[2][..], &[1, 4]] {
        good(with_pauses(|stop| forget(&archive, gone, &o, NO_PROGRESS, stop)).0, "forget with pauses");
        was.retain(|number, _| !gone.contains(number));
        for (number, files) in &was {
            let (a, to) = (good(open_at(&archive, *number, ""), "open"), s.fresh());
            good(a.extract_all(&to), "extract");
            same_files(&files_in(&to), files, &format!("version {number} without {gone:?}"));
        }
    }
}

/// Rights, links and names that Windows does not know.
#[test]
fn peculiar_files() {
    let _alone = alone();
    let s = Scratch::new("peculiar versions");
    let (archive, all, folder) = (s.join("a.furl"), s.join("all"), s.join("all/in"));
    if !add_peculiar_files(&folder, false) {
        return println!("there is nothing of that kind here");
    }
    let keep = |what: &str| {
        let r = snapshot(&archive, &[folder.clone().into()], &at_level(Level::Balanced), NO_PROGRESS, &never());
        (good(r, what).version.unwrap().read, look(&all))
    };
    let (_, first) = keep("first");
    assert_eq!(keep("nothing has changed"), (0, first.clone()));
    add_peculiar_files(&folder, true);
    let (_, second) = keep("other rights, another link");
    for (number, tree) in [(1, &first), (2, &first), (3, &second)] {
        is_as_it_was(&s, &archive, number, "", tree, "peculiar files");
    }
}

/// Several that want to add a version at the same time: every one that succeeds is there.
#[test]
fn two_at_once() {
    let _alone = alone();
    let s = Scratch::new("two");
    let archive = s.join("a.furl");
    for t in 0..4 {
        save(s.join(format!("in{t}/{t}.txt")), format!("this is {t}").repeat(1000 * t + 1));
    }
    good(keep(&archive, &s.join("in0"), &at_level(Level::Fast)), "first");
    let made = Mutex::new(BTreeMap::from([(1, 0)]));
    std::thread::scope(|scope| {
        for t in 0..4 {
            let (made, archive, folder) = (&made, &archive, s.join(format!("in{t}")));
            scope.spawn(move || {
                // Until all have had their turn, however often others were quicker: with few processors a number of tries is over in no time.
                let mut left = or_long(3, 15);
                while left != 0 {
                    match keep(archive, &folder, &at_level(Level::Fast)) {
                        Ok(r) => {
                            left -= 1;
                            assert!(made.lock().unwrap().insert(r.version.unwrap().number, t).is_none());
                        }
                        Err(e) => assert_eq!((e.code, e.os_code), (Errc::AccessDenied, IN_USE[0]), "{e}"),
                    }
                }
            });
        }
    });
    let (made, a) = (made.into_inner().unwrap(), good(open_with(&archive, ""), "open"));
    assert_eq!(made.len(), 1 + 4 * or_long(3, 15));
    let there: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
    assert!(there.iter().eq(made.keys()), "there is {there:?}, but these have been made: {made:?}");
    for (n, t) in made {
        let a = good(open_at(&archive, n, ""), "open one");
        assert_eq!(good(a.whole(0), "read"), load(s.join(format!("in{t}/{t}.txt"))), "version {n}");
    }
}

/// What is left out of a group is empty for whoever reads it, so nothing in there may be copied from, even if its bytes are at hand while
/// the group is packed.
#[test]
fn nothing_is_copied_from_holes() {
    let _alone = alone();
    let s = Scratch::new("holes");
    let mut c = Content::new("holes");
    let mut noise = |n: usize| (0..n).map(|_| c.rng.number() as u8).collect::<Vec<u8>>();
    let (block, end) = (noise(20_000), noise(100));
    let whole = |archive: &Path, what: &str| good(good(open_with(archive, ""), what).check(), what);
    for level in [Level::Fast, Level::Balanced, Level::Maximum, Level::Ultra] {
        let (o, archive) = (at_level(level), s.join(format!("{level:?}.furl")));
        // A file has moved, so an earlier version has all of it. The one behind it has a block twice, and in front of the second one stands
        // what the first file ends with: the copy goes back as far as it can.
        let folder = s.join(format!("moved at {level:?}"));
        save(folder.join("a.dat"), [&noise(30_000)[..], &end].concat());
        good(keep(&archive, &folder, &o), "first");
        fs::rename(folder.join("a.dat"), folder.join("b1.dat")).unwrap();
        save(folder.join("b2.dat"), [&block[..], &end, &block].concat());
        good(keep(&archive, &folder, &o), "moved");
        whole(&archive, &format!("{level:?}: a file has moved"));

        // One file is a copy of another, which goes, together with one that is large enough for the group to be packed again.
        let archive = s.join(format!("{level:?}, forgotten.furl"));
        let folder = s.join(format!("forgotten at {level:?}"));
        save(folder.join("a.dat"), &block);
        save(folder.join("b.dat"), [&noise(50)[..], &block, &noise(50)].concat());
        save(folder.join("c.dat"), noise(200_000));
        good(keep(&archive, &folder, &o), "both");
        fs::remove_file(folder.join("a.dat")).unwrap();
        fs::remove_file(folder.join("c.dat")).unwrap();
        good(keep(&archive, &folder, &o), "one");
        whole(&archive, &format!("{level:?}: before"));
        let size = good(drop_versions(&archive, &[1], &o), "forget").bytes_packed;
        assert!(size < 60_000, "{level:?}: {size} bytes are left, so nothing was packed again");
        whole(&archive, &format!("{level:?}: a file is gone from which another one was copied"));
    }
}

/// All that is still needed of a group can be copies from earlier ones. Up to 1.5.2 nobody could take out such versions.
#[test]
fn groups_with_nothing_of_their_own() {
    let _alone = alone();
    let s = Scratch::new("nothing");
    for level in Level::ALL {
        let what = &format!("{level:?}")[..];
        let (archive, mut desk) = (s.join(format!("{what}.furl")), Desk::new(s.join(what), "nothing"));
        let o = at_level(level);
        let [old, new, part] = ["old.dat", "new.dat", "part.dat"].map(|n| desk.folder.join(n));
        let data = desk.c.make(Kind::Random, 1_000_000);
        desk.write(&old, &data);
        good(keep(&archive, &desk.folder, &o), what);
        let more = desk.c.make(Kind::Random, 400_000);
        desk.write(&new, more);
        desk.write(&part, &data[300_000..]);
        good(keep(&archive, &desk.folder, &o), what);
        fs::remove_file(&new).unwrap();
        let tree = desk.settle();
        good(keep(&archive, &desk.folder, &o), what);
        let size = good(drop_versions(&archive, &[2], &o), what).bytes_packed;
        assert!(size < 1_020_000, "{what}: {size} bytes are left");
        is_as_it_was(&s, &archive, 3, "", &tree, what);
    }
}

/// Behind the contents of packed files lie notes about their packers. A file can go on with the same byte by chance, but nobody may copy from there:
/// that would nail the notes to their place, and versions could not be taken out any more.
#[test]
fn notes_are_nobodys_neighbours() {
    let _alone = alone();
    let s = Scratch::new("notes");
    for level in [Level::Balanced, Level::Maximum, Level::Ultra] {
        let what = &format!("{level:?}")[..];
        let (archive, mut desk) = (s.join(format!("{what}.furl")), Desk::new(s.join(what), "notes"));
        let o = at_level(level);
        // with that byte they are a multiple of four, or it would be cut off again
        let digits: Vec<u8> = (0..150_003).map(|_| b"0123456789abcdef"[desk.c.rng.below(16)]).collect();
        let packed = Wrap::Gzip.around(&Packer::usual(0).pack(&digits, &mut desk.c.rng), &digits, &mut desk.c.rng);
        let noise = desk.c.make(Kind::Random, 300_000);
        desk.write(&desk.folder.join("packed.gz"), packed);
        desk.write(&desk.folder.join("noise.dat"), &noise);
        good(keep(&archive, &desk.folder, &o), what);
        // one of them is the first byte of the notes
        for (b, more) in (0..=255u8).zip(noise.chunks(100)) {
            desk.write(&desk.folder.join(format!("{b}.txt")), [&digits[..], &[b], more].concat());
        }
        fs::remove_file(desk.folder.join("noise.dat")).unwrap();
        let tree = desk.settle();
        let before = good(keep(&archive, &desk.folder, &o), what).bytes_packed;
        let size = good(drop_versions(&archive, &[1], &o), what).bytes_packed;
        assert!(size + 290_000 < before, "{what}: {before} bytes before, {size} now");
        is_as_it_was(&s, &archive, 2, "", &tree, what);
    }
}

/// What is packed inside of a file is remembered like a file, and looked up like one: whether it comes packed first or plain, and whoever has packed it.
#[test]
fn contents_of_packed_files_are_known() {
    let _alone = alone();
    let s = Scratch::new("contents");
    let mut c = Content::new("contents");
    // no letters that could stand for bytes, see `letters_that_are_known`
    let digits: Vec<u8> = (0..400_000).map(|_| b" .,;:!?-_()[]{}<"[c.rng.below(16)]).collect();
    let mut packed =
        |manner: usize, wrap: Wrap| wrap.around(&Packer::usual(manner).pack(&digits, &mut c.rng), &digits, &mut c.rng);
    let (one, other) = (packed(0, Wrap::Gzip), packed(1, Wrap::Zip));
    let all = [("plain.txt", &digits), ("one.gz", &one), ("other.zip", &other)];
    let ways = [(1, 0), (0, 1), (1, 2), (2, 1)];
    for (level, (first, second)) in [Level::Balanced, Level::Maximum].into_iter().flat_map(|l| ways.map(|w| (l, w))) {
        let what = format!("{level:?}, {} and then {}", all[first].0, all[second].0);
        let (folder, archive) = (s.fresh(), s.fresh().join("a.furl"));
        let o = at_level(level);
        save(folder.join(all[first].0), all[first].1);
        let v = good(keep(&archive, &folder, &o), &what).version.unwrap();
        assert!(v.added > 200_000, "{what}: {} bytes for half a byte from each of 400,000", v.added);
        save(folder.join(all[second].0), all[second].1);
        let v = good(keep(&archive, &folder, &o), &what).version.unwrap();
        assert!(v.added < 20_000, "{what}: the second one adds {} bytes", v.added);
        // under another name
        fs::rename(folder.join(all[second].0), folder.join("renamed")).unwrap();
        let v = good(keep(&archive, &folder, &o), &what).version.unwrap();
        assert!(v.added < 1_000, "{what}: {} bytes for another name", v.added);
        // nothing is left of the first one but what the second one needs
        fs::remove_file(folder.join(all[first].0)).unwrap();
        good(keep(&archive, &folder, &o), &what);
        let left = good(drop_versions(&archive, &[1, 2, 3], &o), &what).bytes_packed;
        assert!(left < 260_000, "{what}: {left} bytes are left");
        good(good(open_with(&archive, ""), &what).check(), &what);
        save(folder.join(all[first].0), all[first].1);
        let v = good(keep(&archive, &folder, &o), &what).version.unwrap();
        assert!(v.added < 20_000, "{what}: {} bytes after versions have gone", v.added);
        good(good(open_with(&archive, ""), &what).check(), &what);
    }
}

/// A mailbox that grows, with things attached to e-mails as letters. What came before is known, whether an older version has the letters as they are or the bytes that they stand for: letters that are there already
/// would only be stored a second time if they were opened.
#[test]
fn letters_that_are_known() {
    let _alone = alone();
    let s = Scratch::new("known letters");
    let mut c = Content::new("known letters");
    let mut mail = |n: usize| -> Vec<u8> {
        let (words, attached) = (c.make(Kind::Text, 300), c.make(Kind::Random, n));
        [&words[..], b"\r\n\r\n", &Typist::of_mail().set(&attached), b"\r\n--next--\r\n"].concat()
    };
    let (inbox, new) = ((0..8).flat_map(|_| mail(40_000)).collect::<Vec<u8>>(), mail(10_000));
    // at the first level nobody opens anything
    for (first, second) in [
        (Level::Fast, Level::Balanced),
        (Level::Balanced, Level::Balanced),
        (Level::Maximum, Level::Ultra),
        (Level::Fast, Level::Maximum),
    ] {
        let what = format!("{first:?}, then {second:?}");
        let (folder, archive) = (s.fresh(), s.fresh().join("a.furl"));
        save(folder.join("Inbox"), &inbox);
        let v = good(keep(&archive, &folder, &at_level(first)), &what).version.unwrap();
        assert!(v.added > 320_000, "{what}: {} bytes", v.added);
        let more = [&inbox[..], &new].concat();
        save(folder.join("Inbox"), &more);
        let v = good(keep(&archive, &folder, &at_level(second)), &what).version.unwrap();
        assert!((10_000..30_000).contains(&v.added), "{what}: {} bytes for an e-mail with 10,000", v.added);
        // everything is there, also when the first version has gone
        good(good(open_with(&archive, ""), &what).check(), &what);
        good(drop_versions(&archive, &[1], &at_level(second)), &what);
        let out = s.fresh();
        good(good(open_with(&archive, ""), &what).extract_all(&out), &what);
        assert!(fs::read(out.join("Inbox")).unwrap() == more, "{what}: another mailbox");
    }
}

/// Cases that have nothing to do with each other: most of their time they wait for the disk.
fn side_by_side<T: Sync>(cases: &[T], look: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let work = || {
        while let Some(case) = cases.get(next.fetch_add(1, Relaxed)) {
            look(case);
        }
    };
    std::thread::scope(|s| (0..8).for_each(|_| _ = s.spawn(work)));
}

/// The power fails while a version is written. What has reached the disk by then is any part of it, but the page that makes it count comes
/// last. Or that page itself is torn.
#[test]
fn torn_writes() {
    let _alone = alone();
    let s = Scratch::new("torn");
    for password in ["", "secret"] {
        let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join(format!("in{password}")), "torn"));
        let o = CreateOptions { password: password.into(), ..at_level(Level::Balanced) };
        some_files(&desk.folder, &mut desk.c, 12, 60_000);
        let mut trees = vec![desk.settle()];
        good(keep(&archive, &desk.folder, &o), "first");
        for round in 0..or_long(4, 20) {
            let before = load(&archive);
            for _ in 0..4 {
                desk.work();
            }
            trees.push(desk.settle());
            let number = good(keep(&archive, &desk.folder, &o), "make").version.unwrap().number;
            let after = load(&archive);
            // the first sectors that differ are those of the page
            let page = (0..after.len()).find(|&i| before.get(i) != Some(&after[i])).unwrap() / 4096;
            assert!((1..3).contains(&page), "only a page is written over");
            let old = before.len();
            assert!(
                before[..page * 4096] == after[..page * 4096]
                    && before[(page + 1) * 4096..] == after[(page + 1) * 4096..old]
            );
            let mut cases = Vec::new();
            for i in 0..or_long(8, 40) {
                let what = format!("password {password:?}, round {round}, case {i}");
                let torn = i % 2 == 0;
                let mut bytes = before.clone();
                bytes.extend_from_slice(&after[old..]);
                if !torn {
                    // some of the new sectors are there, others not, and the file may be shorter
                    for sector in bytes[old..].chunks_mut(512) {
                        match desk.c.rng.below(4) {
                            0 => sector.fill(0),
                            1 => sector.iter_mut().for_each(|b| *b = desk.c.rng.number() as u8),
                            _ => {}
                        }
                    }
                    bytes.truncate(old + desk.c.rng.below(after.len() - old + 1));
                } else {
                    // all data, and some sectors of the page
                    let mut whole = true;
                    for k in (0..4096).step_by(512) {
                        let place = page * 4096 + k..page * 4096 + k + 512;
                        if before[place.clone()] != after[place.clone()] {
                            match desk.c.rng.below(3) {
                                0 => whole = false,
                                1 => {
                                    bytes[place].iter_mut().for_each(|b| *b = desk.c.rng.number() as u8);
                                    whole = false;
                                }
                                _ => bytes[place.clone()].copy_from_slice(&after[place]),
                            }
                        }
                    }
                    if whole {
                        continue;
                    }
                }
                let n = 1 + desk.c.rng.below(number as usize - 1) as u32;
                cases.push((what, bytes, n));
            }
            side_by_side(&cases, |(what, bytes, n)| {
                let bad = s.fresh().join("torn.furl");
                save(&bad, bytes);
                let a = good(open_with(&bad, password), what);
                assert_eq!(a.info().versions.len() as u32, number - 1, "{what}");
                // a page that is neither the old nor the new one tells that there was something newer
                let is_torn = [4096, 8192].iter().any(|&at| {
                    let of = |all: &[u8]| all[at..at + 4096].to_vec();
                    of(bytes) != of(&before) && of(bytes) != of(&after)
                });
                assert_eq!(a.info().damaged, is_torn, "{what}: {}", a.info().flaw);
                assert_eq!(a.info().flaw.contains("latest changes"), is_torn, "{what}: {}", a.info().flaw);
                assert_eq!(a.check().is_err(), is_torn, "{what}: test");
                drop(a);
                is_as_it_was(&s, &bad, *n, password, &trees[*n as usize - 1], what);
                // and life goes on
                let r = good(keep(&bad, &desk.folder, &o), what);
                // no number is ever given to another version, not even that of a lost one
                let next = number + u32::from(is_torn);
                assert_eq!(r.version.unwrap().number, next, "{what}");
                assert_eq!((r.skipped.len(), r.stale.is_some()), (usize::from(is_torn), is_torn), "{what}");
                assert_eq!(fs::metadata(&bad).unwrap().len(), r.bytes_packed, "{what}");
                is_as_it_was(&s, &bad, next, password, &trees[number as usize - 1], what);
                remove_all(bad.parent().unwrap()).unwrap();
            });
        }
        fs::remove_file(&archive).unwrap();
    }
}

/// Damage anywhere: either it does not matter for a version, or that is not called good.
#[test]
fn damage_is_found() {
    let _alone = alone();
    let s = Scratch::new("damage");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "damage"));
    let o = at_level(Level::Balanced);
    some_files(&desk.folder, &mut desk.c, 12, 60_000);
    let mut trees = vec![desk.settle()];
    good(keep(&archive, &desk.folder, &o), "first");
    for _ in 0..3 {
        for _ in 0..3 {
            desk.work();
        }
        trees.push(desk.settle());
        good(keep(&archive, &desk.folder, &o), "make");
    }
    let bytes = load(&archive);
    let mut place = |i: usize| if i % 3 == 0 { desk.c.rng.below(3 * 4096) } else { desk.c.rng.below(bytes.len()) };
    let places: Vec<usize> = (0..or_long(60, 1000)).map(&mut place).collect();
    let cases: Vec<(usize, u32)> = places.into_iter().map(|at| (at, desk.c.rng.below(8) as u32)).collect();
    side_by_side(&cases, |&(at, bit)| {
        let mut b = bytes.clone();
        b[at] ^= 1 << bit;
        let bad = s.fresh().join("bad.furl");
        save(&bad, &b);
        let Ok(a) = open_with(&bad, "") else { return };
        let all_good = a.check().is_ok();
        assert!(!a.info().damaged || !all_good, "damage at {at} is passed over");
        let there: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
        drop(a);
        for n in there {
            let to = s.fresh();
            let r = open_at(&bad, n, "").and_then(|a| a.extract_all(&to));
            if r.is_ok_and(|r| r.skipped.is_empty()) {
                same(&trees[n as usize - 1], &look(&to), &format!("damage at {at}, version {n}"));
            } else {
                assert!(!all_good, "damage at {at}: the test has not found it");
            }
            remove_all(&to).unwrap();
        }
        remove_all(bad.parent().unwrap()).unwrap();
    });
}

/// What versions of a large file have in common is only unpacked once when all of them are tested. That finds the same damage as extracting each of them does, whether only one of them needs the place or all do.
#[test]
fn what_versions_have_in_common_is_tested_once() {
    const VERSIONS: usize = 5;
    const MB: usize = 1 << 20;
    let _alone = alone();
    for level in [Level::Balanced, Level::Store] {
        let s = Scratch::new("in-common");
        let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "in-common"));
        let o = at_level(level);
        let disk = desk.folder.join("disk");
        let mut data = [desk.c.make(Kind::Random, 5 * MB), desk.c.make(Kind::Program, 4 * MB)].concat();
        // something that comes twice, also in the same version
        let again = data[MB..2 * MB].to_vec();
        data.extend(again);
        for n in 0..VERSIONS {
            desk.write(&disk, &data);
            desk.settle();
            good(keep(&archive, &desk.folder, &o), "make");
            let more = desk.c.make(Kind::Random, 400_000);
            data[(2 * n + 1) * MB + 70_000..][..more.len()].copy_from_slice(&more);
        }
        let saved = SAVED.load(Relaxed);
        let all = good(good(open_with(&archive, ""), "open").check(), "check");
        assert_eq!((all.files as usize, all.bytes_in as usize), (VERSIONS, VERSIONS * data.len()));
        let saved = SAVED.load(Relaxed) - saved;
        assert!(saved as usize >= 4 * 7 * MB, "{level:?}: {saved} bytes");

        let bytes = load(&archive);
        // the first version, and then a little more for each of the others
        let first = good(open_with(&archive, ""), "open").info().versions[0].added as usize;
        let places = (1..16).map(|i| first * i / 16).chain((1..16).map(|i| first + (bytes.len() - first) * i / 16));
        let places: Vec<usize> = places.collect();
        let found = Mutex::new(BTreeSet::new());
        side_by_side(&places, |&at| {
            let mut b = bytes.clone();
            b[at] ^= 1;
            let to = s.fresh();
            let bad = to.join("bad.furl");
            save(&bad, &b);
            // in lists and pages, which others look at
            let Ok(a) = open_with(&bad, "") else { return };
            if a.info().damaged {
                return;
            }
            let r = good(a.test(NO_PROGRESS, &never()), "a list of what is damaged");
            let lost = (1..=VERSIONS as u32).filter(|n| {
                let out = to.join(format!("{n}"));
                let r = good(good(open_at(&bad, *n, ""), "open").extract_all(&out), "extract");
                assert!(r.skipped.iter().all(|x| x.path.ends_with("disk")), "{:?}", r.skipped);
                !r.skipped.is_empty()
            });
            let lost = lost.count();
            assert_eq!(VERSIONS - r.files as usize, lost, "{level:?}: damage at {at}");
            assert!(r.skipped.len() == usize::from(lost != 0) && r.skipped.iter().all(|x| x.path.ends_with("disk")));
            found.lock().unwrap().insert(lost);
            drop(a);
            remove_all(&to).unwrap();
        });
        let found = found.into_inner().unwrap();
        assert!(found.contains(&1) && found.contains(&VERSIONS), "{level:?}: {found:?}, so this says little");
    }
}

/// An archive with some versions of a small folder, which has changed once more since the last one.
struct Past {
    bytes: Vec<u8>,
    /// Of every version: names, folder or not, sizes, times, attributes and checksums. These have been compared with what was packed.
    lists: Vec<Vec<(String, bool, u64, u64, u32, u64)>>,
    desk: Desk,
    /// What the folder has now.
    last: Tree,
    /// A file that all versions have.
    some: String,
}
impl Past {
    fn new(s: &Scratch, name: &str, versions: u32, o: &CreateOptions) -> Self {
        let (archive, mut desk) = (s.fresh().join("a.furl"), Desk::new(s.fresh(), name));
        some_files(&desk.folder, &mut desk.c, 10, 40_000);
        let some = desk.files()[0].strip_prefix(&desk.folder).unwrap().to_string_lossy().replace('\\', "/");
        let mut lists = Vec::new();
        for number in 1..=versions {
            let tree = desk.settle();
            good(keep(&archive, &desk.folder, o), "make");
            is_as_it_was(s, &archive, number, &o.password, &tree, name);
            lists.push(Self::list(&*good(open_at(&archive, number, &o.password), "open")));
            let (files, new) = (desk.files(), desk.new_path());
            let size = 5000 + desk.c.rng.below(30_000);
            let data = desk.c.any(size);
            desk.write(&new, data);
            let changed = &files[1 + number as usize];
            let data = [load(changed), desk.c.any(700)].concat();
            desk.write(changed, data);
        }
        let last = desk.settle();
        Self { bytes: load(&archive), lists, desk, last, some }
    }
    fn list(a: &dyn Archive) -> Vec<(String, bool, u64, u64, u32, u64)> {
        let of = |e: &Entry| (e.path.clone(), e.is_folder(), e.size, e.modified, e.attributes, e.checksum);
        a.entries().iter().map(of).collect()
    }
    /// Whether all versions but for the first ones are in an archive as they were, and all of their contents can be had.
    fn is_all_there(&self, archive: &Path, password: &str, but_for: usize, what: &str) {
        for (number, list) in (1..).zip(&self.lists).skip(but_for) {
            let what = format!("{what}, version {number}");
            let a = good(open_at(archive, number, password), &what);
            assert_eq!(a.info().version, number, "{what}");
            good(a.check(), &what);
            assert!(Self::list(&*a) == *list, "{what}: it has another list");
        }
    }
}
/// All ways to change an archive that keeps versions, and how many of the oldest ones that takes away.
const WAYS: [(&str, usize); 4] = [("a snapshot", 0), ("adding", 0), ("deleting", 0), ("forgetting the first", 1)];
fn change_in_a_way(way: usize, archive: &Path, folder: &Path, some: &str, o: &CreateOptions) -> Result<Stats> {
    let request = |add: Vec<Input>, remove: Vec<String>| {
        let request = UpdateRequest { add, remove, ..Default::default() };
        update(archive, &request, o, NO_PROGRESS, &never())
    };
    match way {
        0 => keep(archive, folder, o),
        1 => request(vec![input("Cargo.toml", "one more")], Vec::new()),
        2 => request(Vec::new(), vec![some.into()]),
        _ => drop_versions(archive, &[1], o),
    }
}

/// A disk that does not read a place of such an archive any more: that costs the same as if somebody had overwritten the place, whether it is the beginning, a page, a sheet or contents. And whoever changes the
/// archive in spite of it makes nothing worse: what the disk refuses today, perhaps the newest version, it may read tomorrow.
#[test]
fn versions_on_a_disk_with_bad_sectors() {
    const SECTOR: usize = 4096;
    /// Of a version: its number, how many files are named or why there is none, and what is there, with checksums.
    type Left = (u32, std::result::Result<usize, Errc>, Vec<(String, u64)>);
    let _alone = alone();
    let s = Scratch::new("bad-sectors");
    // to make a key out of a password takes as long as all the rest
    for (password, some_more) in [("", or_long(30, 400)), ("secret", or_long(3, 100))] {
        let o = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        let (past, mut c) = (Past::new(&s, "bad-sectors", 4, &o), Content::new("sectors"));
        let bytes = &past.bytes;
        let sectors = bytes.len().div_ceil(SECTOR);
        // the header, both pages, and what comes behind them
        let mut places: Vec<usize> = (0..sectors.min(6)).chain([sectors - 1]).collect();
        places.extend((0..some_more).map(|_| c.rng.below(sectors)));
        let costs = AtomicUsize::new(0);
        side_by_side(&places, |&n| {
            let what = format!("password {password:?}, sector {n} of {sectors}");
            let folder = s.fresh();
            let (overwritten, bad) = (folder.join("overwritten.furl"), folder.join("bad.furl"));
            let place = n * SECTOR..((n + 1) * SECTOR).min(bytes.len());
            let mut b = bytes.clone();
            b[place.clone()].iter_mut().for_each(|x| *x ^= 0x5a);
            save(&overwritten, &b);
            save(&bad, bytes);
            let refused = place.start as u64..place.end as u64;
            let disk =
                || BadDisk { file: bad.clone(), places: vec![refused.clone()], code: BAD_SECTOR, ..Default::default() };
            pretend_bad(disk());
            // what is left of every version that is there, and whether anybody says that the disk is to blame
            let left = |archive: &Path| -> Result<(bool, Vec<(Left, bool, bool)>)> {
                let a = open_with(archive, password)?;
                let of = |n: u32| {
                    let to = s.fresh();
                    let r = open_at(archive, n, password).and_then(|a| a.extract_all(&to));
                    let there = files_in(&to).into_iter().map(|(name, data)| (name, hash_leaf(&data, 0))).collect();
                    remove_all(&to).unwrap();
                    let is_whole = r.as_ref().is_ok_and(|r| r.skipped.is_empty());
                    let blames = r.as_ref().is_ok_and(|r| r.disk_fails);
                    ((n, r.map(|r| r.skipped.len()).map_err(|e| e.code), there), is_whole, blames)
                };
                Ok((a.info().damaged, a.info().versions.iter().map(|v| of(v.number)).collect()))
            };
            // without a list of what is in there nothing can be had of either
            let (is, expected) = match (left(&bad), left(&overwritten)) {
                (Ok(is), Ok(expected)) => (is, expected),
                (is, expected) => {
                    let why = |r: Result<_>| r.err().map(|e| e.code);
                    assert_eq!(why(is), why(expected), "{what}");
                    costs.fetch_add(1, Relaxed);
                    ((false, Vec::new()), (false, Vec::new()))
                }
            };
            let but_for_blame =
                |x: &(bool, Vec<(Left, bool, bool)>)| (x.0, x.1.iter().map(|x| x.0.clone()).collect::<Vec<_>>());
            assert_eq!(but_for_blame(&is), but_for_blame(&expected), "{what}");
            for ((n, ..), is_whole, blames) in &is.1 {
                assert!(*is_whole || *blames, "{what}, version {n}: nobody says that it is the disk");
                costs.fetch_add(usize::from(!is_whole), Relaxed);
            }
            // The disk is good again afterwards: what was there before has to be there still, whatever somebody has tried meanwhile, and whether that has worked or not.
            for (k, (way, gone)) in WAYS.into_iter().enumerate() {
                // the header and both pages in every way, and the others in one of them
                if n > 2 && k != n % WAYS.len() {
                    continue;
                }
                save(&bad, bytes);
                pretend_bad(disk());
                let r = change_in_a_way(k, &bad, &past.desk.folder, &past.some, &o);
                repair(&bad);
                let what = format!("{what}, {way}");
                if n <= 2 {
                    let e = r.as_ref().expect_err(&format!("{what}: nobody knows what the newest state is"));
                    assert!(e.detail.contains("so nothing was changed"), "{what}: {e:?}");
                }
                past.is_all_there(&bad, password, if r.is_ok() { gone } else { 0 }, &what);
                if r.is_ok() && k == 0 {
                    is_as_it_was(&s, &bad, past.lists.len() as u32 + 1, password, &past.last, &what);
                }
            }
            remove_all(&folder).unwrap();
        });
        assert!(costs.into_inner() > 3, "hardly any of these places was needed");
    }
}
/// A drive that is away for a moment, as those on a network can be. Whoever changes an archive just then hears of it, or it works in spite of that, but no version gets lost: not even if just the look at the
/// beginning fails that tells whether there are any.
#[test]
fn versions_on_a_disk_that_is_away_for_a_moment() {
    let _alone = alone();
    let s = Scratch::new("away");
    let o = at_level(Level::Fast);
    let (past, mut c) = (Past::new(&s, "away", 3, &o), Content::new("moments"));
    let (failed, worked) = (AtomicUsize::new(0), AtomicUsize::new(0));
    for (k, (way, gone)) in WAYS.into_iter().enumerate() {
        let on = |disk: BadDisk| {
            let folder = s.fresh();
            let archive = folder.join("a.furl");
            save(&archive, &past.bytes);
            pretend_bad(BadDisk { file: archive.clone(), ..disk });
            let r = change_in_a_way(k, &archive, &past.desk.folder, &past.some, &o);
            (r, repair(&archive).unwrap().asked, archive)
        };
        let (r, requests, _) = on(BadDisk::default());
        good(r, way);
        let mut cases: Vec<_> = (0..requests.min(12)).flat_map(|from| (1..6).map(move |n| from..from + n)).collect();
        cases.extend((0..or_long(40, 2000)).map(|_| c.rng.below(requests)).map(|from| from..from + 1 + from % 3));
        side_by_side(&cases, |away| {
            for code in [BAD_SECTOR, GONE] {
                let (r, _, archive) = on(BadDisk { away: away.clone(), code, ..Default::default() });
                let what = format!("{way}, away for {away:?} of {requests} requests, {code}");
                // A refusal says that nothing was changed. Whoever hears that the drive has gone does not know how far that has come.
                past.is_all_there(&archive, "", if r.is_ok() || code == GONE { gone } else { 0 }, &what);
                if r.is_ok() && k == 0 {
                    is_as_it_was(&s, &archive, past.lists.len() as u32 + 1, "", &past.last, &what);
                }
                if let Err(e) = &r {
                    // what Furl reads back may be what the disk does not have at that moment
                    assert!(!e.is_internal() || e.detail == NOT_READ_BACK, "{what}: {e:?}");
                }
                if r.is_ok() { &worked } else { &failed }.fetch_add(1, Relaxed);
                remove_all(archive.parent().unwrap()).unwrap();
            }
        });
    }
    let (failed, worked) = (failed.into_inner(), worked.into_inner());
    assert!(failed > 50 && worked > 5, "{failed} times somebody has heard of it, {worked} times it has worked");
}

/// The first change by a Furl with a newer format writes the header once more, in place. The power can fail in the middle of that, and what the disk makes of it then is up to the disk: every version is still there
/// all the same, and the archive can go on.
#[test]
fn the_header_is_written_once_more() {
    const HEADER: usize = 64;
    const PAGE: usize = 4096;
    let _alone = alone();
    let (s, mut c) = (Scratch::new("header"), Content::new("header"));
    for (name, password) in [("1.5.0-2-versions", ""), ("1.5.0-3-versions-secret", "secret"), ("1.5.2-2-notes", "")] {
        let before = load(format!("tests/released/{name}.furl"));
        let options = CreateOptions { password: password.into(), level: Level::Fast, ..Default::default() };
        let request = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
        let change = |archive: &Path| update(archive, &request, &options, NO_PROGRESS, &never());
        let files_of =
            |a: &dyn Archive| -> Vec<_> { a.entries().iter().map(|e| (e.path.clone(), e.checksum)).collect() };
        // the versions, and what is in the latest one
        let look_at = |archive: &Path, what: &str| {
            assert_eq!(keeps_versions(archive), Some(true), "{name}, {what}");
            let a = good(open_with(archive, password), what);
            assert!(!a.info().damaged, "{name}, {what}");
            (a.info().versions.iter().map(|v| v.number).collect::<Vec<_>>(), files_of(&*a))
        };
        // what is in all of them, and whether it comes out
        let contents = |archive: &Path, what: &str| -> Vec<_> {
            let of = |n: u32| {
                let a = good(open_at(archive, n, password), what);
                good(a.check(), what);
                (n, files_of(&*a))
            };
            look_at(archive, what).0.into_iter().map(of).collect()
        };
        let archive = s.join("a.furl");
        save(&archive, &before);
        let (was, latest) = (contents(&archive, "as it was"), look_at(&archive, "as it was"));
        good(change(&archive), name);
        let (after, now) = (load(&archive), contents(&archive, "changed"));
        assert!(now[..was.len()] == was && now.len() == was.len() + 1);
        let (old, header) = (&before[..HEADER], &after[..HEADER]);
        assert!(old[7] == 4 && header[7] == 5);

        // Before anybody touches it, there is a page with a copy where the next one goes, and nothing else has changed.
        let is_new = |at: &usize| after[*at..at + PAGE] != before[*at..at + PAGE];
        let next = [PAGE, 2 * PAGE].into_iter().find(is_new).unwrap();
        let mut stopped = before.clone();
        stopped[next..next + PAGE].copy_from_slice(&page_of_nothing(header, password));
        save(&archive, &before);
        if let Some(lock) = keep_the_beginning(&archive, HEADER as u32) {
            assert!(change(&archive).is_err(), "{name}: nobody can write to the header");
            drop(lock);
            let there = load(&archive);
            // what is encrypted is other bytes every time
            let is_same = |a: usize, b: usize| there[a..b] == stopped[a..b];
            assert!(is_same(0, next) && is_same(next + PAGE, before.len()) && there.len() == before.len(), "{name}");
            assert!(is_same(next + 8, next + 20) && is_same(next + PAGE - HEADER, next + PAGE), "{name}: no copy");
            assert!(!password.is_empty() || there == stopped, "{name}: the copy does not come first");
            assert!(look_at(&archive, "nobody can write to the header") == latest, "{name}");
        }
        // cut anywhere, or nothing that anybody has ever written
        let mut broken: Vec<Vec<u8>> = (0..=HEADER).map(|n| [&header[..n], &old[n..]].concat()).collect();
        broken.extend([vec![0; HEADER], vec![0xff; HEADER], c.make(Kind::Random, HEADER)]);
        let try_it = |i: usize, archive: &Path| {
            let what = format!("header {i}");
            save(archive, [&broken[i], &stopped[HEADER..]].concat());
            assert!(look_at(archive, &what) == latest, "{name}, {what}");
            if [8, 32, 56, 63].contains(&i) || i > HEADER {
                assert!(contents(archive, &what) == was, "{name}, {what}");
                good(change(archive), &what);
                assert!(load(archive)[..HEADER] == *header, "{name}, {what}: it is not repaired");
                assert!(contents(archive, &what) == now, "{name}, {what}");
            }
        };
        // each has a file of its own, so they need not wait for each other
        let turn = AtomicUsize::new(0);
        std::thread::scope(|all| {
            for k in 0..12 {
                let (try_it, turn, count, archive) = (&try_it, &turn, broken.len(), s.join(format!("{k}.furl")));
                all.spawn(move || {
                    while let Some(i) = Some(turn.fetch_add(1, Relaxed)).filter(|i| *i < count) {
                        try_it(i, &archive);
                    }
                });
            }
        });
        // What happens to it later does no harm either, whatever comes next.
        let damaged = [&broken[HEADER + 3], &after[HEADER..]].concat();
        save(&archive, &damaged);
        assert!(contents(&archive, "damaged later") == now, "{name}");
        good(drop_versions(&archive, &[now[0].0], &options), name);
        assert!(contents(&archive, "without the first") == now[1..] && load(&archive)[..HEADER] == *header, "{name}");
        // Somebody was about to write a version that nobody here knows: this Furl must not take the older copy for what counts.
        let mut newer = damaged.clone();
        let other = 3 * PAGE - next; // the page before
        newer[other..other + PAGE].fill(0);
        let mut copy = header.to_vec();
        copy[7] = 6;
        let check = hash_leaf(&copy[..HEADER - 8], 0);
        copy[HEADER - 8..].copy_from_slice(&check.to_le_bytes());
        for (at, what) in [(other + PAGE - HEADER, "only a copy"), (0, "and the header itself")] {
            newer[at..at + HEADER].copy_from_slice(&copy);
            save(&archive, &newer);
            fails(open_with(&archive, password).map(drop), Errc::UnsupportedVersion, what);
            assert_eq!(keeps_versions(&archive), None, "{name}, {what}");
        }
        // but if only its version is damaged, it is not of another one
        save(&archive, [&header[..7], &[6], &header[8..], &after[HEADER..]].concat());
        assert!(contents(&archive, "another version by mistake") == now, "{name}");
        // a file that has such an archive inside is something else, wherever that lies
        for at in [HEADER, 512, PAGE, 2 * PAGE] {
            save(&archive, [&vec![b'x'; at][..], &after].concat());
            fails(open_with(&archive, password).map(drop), Errc::NotAnArchive, name);
        }
    }
}

/// A list of files with checksums that are right, but it says that a packed file is shorter than it is. What is made again in there would belong to nobody then. Whoever packs that group once more has to call the
/// archive damaged, and must not take it for a mistake of Furl. All versions stay.
#[test]
fn a_list_that_is_wrong_about_a_packed_file() {
    let _alone = alone();
    let s = Scratch::new("wrong-list");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let mut desk = Desk::new(folder.clone(), "wrong-list");
    let (text, noise) = (desk.c.make(Kind::Code, 600_000), desk.c.make(Kind::Random, 300_000));
    let packed = Wrap::Gzip.around(&Packer::usual(1).pack(&text, &mut desk.c.rng), &text, &mut desk.c.rng);
    desk.write(&folder.join("goes"), &noise);
    desk.write(&folder.join("stays.gz"), &packed);
    let options = at_level(Level::Balanced);
    good(keep(&archive, &folder, &options), "first");
    fs::remove_file(folder.join("goes")).unwrap();
    good(keep(&archive, &folder, &options), "second");
    let sound = load(&archive);

    // `size`: what the lists say about that file
    let with_size = |size: u64| {
        save(&archive, &sound);
        let file = io::File::open_to_change(&archive, true).unwrap_or_else(|_| panic!("open"));
        let mut c = Container::of(file, "", None, Some(&VERSIONS), &never()).unwrap_or_else(|_| panic!("open"));
        assert!(c.index.groups.iter().any(|g| !g.remakes.is_empty()), "nothing is made again");
        let old = c.book.as_deref().unwrap();
        let mut new = Book::new();
        new.ledger = Ledger { versions: Vec::new(), groups: Vec::new(), ..old.ledger.clone() };
        let (file, pool) = (c.file.clone(), Pool::new(2).unwrap_or_else(|_| panic!("threads")));
        let write = |at: u64, data: &[u8]| Ok(file.write_at(at, data)?);
        let mut scribe =
            Scribe { write: &write, cipher: None, pool: &pool, at: old.ledger.end, serial: old.ledger.next_serial };
        for (k, v) in old.versions.iter().enumerate() {
            let mut items = c.items_of(k).unwrap_or_else(|_| panic!("a list"));
            items.iter_mut().filter(|x| x.path.ends_with("stays.gz")).for_each(|x| x.size = size);
            new.add(v.clone(), &items, None, &[], &mut scribe).unwrap_or_else(|_| panic!("a list"));
        }
        new.ledger.next_serial = scribe.serial;
        let groups = std::mem::take(&mut c.index.groups);
        new.rewrite(scribe.at, &groups, &file, &None, &pool).unwrap_or_else(|_| panic!("a page"));
    };
    let there = || good(open_with(&archive, ""), "open").info().versions.len();
    let size = packed.len() as u64;
    with_size(size);
    good(drop_versions(&archive, &[1], &options), "as it was");
    assert!(
        there() == 1 && load(&archive).len() < sound.len() - noise.len() / 2,
        "that group is not packed again, so this says nothing"
    );
    for less in [size - 9, size / 2, 100] {
        with_size(less);
        let e = fails(drop_versions(&archive, &[1], &options), Errc::Corrupt, &format!("{less} of {size} bytes"));
        assert!(!e.is_internal() && there() == 2, "{less} of {size} bytes: {e}");
    }
}

/// Somebody deletes a version because its contents are damaged. A few bytes of it would stay so that the next version finds a large piece by its fingerprint, but if nobody can read these, all of it goes.
#[test]
fn a_version_with_damaged_contents_goes() {
    let _alone = alone();
    let s = Scratch::new("damaged-goes");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "damaged-goes"));
    let o = at_level(Level::Balanced);
    let mut data = desk.c.make(Kind::Random, 400_000);
    let file = desk.folder.join("large");
    desk.write(&file, &data);
    let first = desk.settle();
    good(keep(&archive, &desk.folder, &o), "first");
    // in the middle of a piece, and hardly more than a copy leaves out; and enough beside it that the group is packed once more
    data[200_000..200_016].copy_from_slice(b"something else!!");
    desk.write(&file, &data);
    let more = desk.c.make(Kind::Random, 5000);
    desk.write(&desk.folder.join("more"), &more);
    let second = desk.settle();
    good(keep(&archive, &desk.folder, &o), "second");
    let sound = load(&archive);
    let groups =
        |path: &Path| Container::open(path, "", &never()).unwrap_or_else(|e| panic!("open: {e:?}")).index.groups;
    let there = groups(&archive);
    assert_eq!(there.len(), 2);
    let (at, size) = (there[1].at as usize, there[1].size as usize);
    good(drop_versions(&archive, &[2], &o), "without the second one");
    let left = groups(&archive);
    assert!(left.len() == 2 && left[1].size < 500, "nothing stays for a fingerprint, so this says nothing");
    let mut all_gone = 0;
    for place in [0, size / 2, size - 1] {
        let what = format!("byte {place} of {size}");
        let mut bad = sound.clone();
        bad[at + place] ^= 1;
        save(&archive, &bad);
        fails(open_at(&archive, 2, "").and_then(|a| a.check()), Errc::Corrupt, &what);
        good(drop_versions(&archive, &[2], &o), &what);
        // all that is left is sound, and nothing is left that nobody can read
        good(open_with(&archive, "").and_then(|a| a.check()), &what);
        all_gone += usize::from(groups(&archive).len() == 1);
        is_as_it_was(&s, &archive, 1, "", &first, &what);
        fingerprints_are_right(&archive, "", &what);
        good(keep(&archive, &desk.folder, &o), "and it goes on");
        is_as_it_was(&s, &archive, 3, "", &second, &what);
    }
    assert_ne!(all_gone, 0, "none of these places is in what would have stayed, so this says nothing");
}

/// So much of an archive is looked at for every version, for as long as this is there.
struct ReadAtMost(u64);
impl ReadAtMost {
    fn bytes(n: u64) -> Self {
        Self(READ_AT_MOST.swap(n, Relaxed))
    }
}
impl Drop for ReadAtMost {
    fn drop(&mut self) {
        READ_AT_MOST.store(self.0, Relaxed);
    }
}
/// A new version finds contents by their fingerprints in an older one, and the place is damaged by now. Up to 1.7.2 it was refused, every day anew, and with more than 2 GB of new files it took over the damage without a word. The file on the disk is fine, so its
/// contents are stored once more. Where there is too much to look at, nobody finds that out. But then the older version has the same place, and nothing gets worse when it is deleted.
#[test]
fn contents_in_a_damaged_place() {
    let _alone = alone();
    let much = READ_AT_MOST.load(Relaxed);
    for (level, password) in [(Level::Balanced, ""), (Level::Fast, "secret"), (Level::Maximum, ""), (Level::Store, "")]
    {
        // all is read back; what is new is too much for that, but not what it takes from the older version; there is no time for anything
        for most in [much, 4 << 20, 1000] {
            let _most = ReadAtMost::bytes(most);
            let s = Scratch::new("damaged-place");
            let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "damaged-place"));
            let o = CreateOptions { password: password.into(), ..at_level(level) };
            let what = format!("{level:?}, password {password:?}, {most} bytes");
            let data = [desk.c.make(Kind::Random, 1_500_000), desk.c.make(Kind::Program, 700_000)].concat();
            let (image, moved) = (desk.folder.join("image"), desk.folder.join("moved"));
            desk.write(&image, &data);
            desk.settle();
            good(keep(&archive, &desk.folder, &o), &what);
            let mut bytes = load(&archive);
            let at = bytes.len() / 3;
            bytes[at] ^= 1;
            save(&archive, &bytes);
            fs::remove_file(&image).unwrap();
            desk.write(&moved, [&data[..1_900_000], b"something new", &data[1_900_000..]].concat());
            desk.write(&desk.folder.join("zeros"), vec![0; 5 << 20]);
            let tree = desk.settle();
            let r = good(keep(&archive, &desk.folder, &o), &what);
            let is_intact = |n: u32| good(open_at(&archive, n, password), &what).check().is_ok();
            assert!(!is_intact(1), "{what}: nothing is damaged, so this says nothing");
            if most == 1000 {
                // it can turn up by chance, and then people hear that more may be wrong
                let is_told = r.skipped.iter().all(|x| x.reason.detail.contains("in the new version as well"));
                assert!(is_told && r.skipped.len() == usize::from(r.stale.is_some()), "{what}: {:?}", r.skipped);
                assert!(!is_intact(2), "{what}: somebody has looked after all");
                // it goes, or nothing happens: that is so if what stays would have to be packed again, and nobody can read it
                let gone = drop_versions(&archive, &[1], &o);
                assert!(gone.as_ref().err().is_none_or(|e| e.code == Errc::Corrupt), "{what}: {gone:?}");
                let there = good(open_with(&archive, password), &what).info().versions.len();
                assert_eq!(there, if gone.is_ok() { 1 } else { 2 }, "{what}");
                // what is left of the file is what the older version had left of it
                let a = good(open_at(&archive, 2, password), &what);
                let to = s.fresh();
                let named = good(a.extract_all(&to), &what).skipped;
                let there = files_in(&to);
                assert!(named.len() == 1 && there["zeros"] == vec![0; 5 << 20], "{what}: {named:?}");
                continue;
            }
            is_as_it_was(&s, &archive, 2, password, &tree, &what);
            // people hear of it, and no older version goes this time
            assert_eq!((r.skipped.len(), &r.skipped[0].path), (1, &archive), "{what}");
            assert!(r.skipped[0].reason.detail.contains("damaged"), "{what}: {:?}", r.skipped);
            assert_eq!(r.stale.as_ref(), Some(&archive), "{what}");
            the_next_one_is_quiet(&archive, password, &desk, &o, &what);
            good(drop_versions(&archive, &[1], &o), &what);
            is_as_it_was(&s, &archive, 2, password, &tree, &what);
        }
    }
}
/// The same contents under one more name come from the good place now, and nobody hears of the damage again.
#[track_caller]
fn the_next_one_is_quiet(archive: &Path, password: &str, desk: &Desk, o: &CreateOptions, what: &str) {
    let before = load(archive);
    let more = desk.folder.join("once more");
    save(&more, [&load(desk.folder.join("moved"))[..], b"!"].concat());
    let r = good(keep(archive, &desk.folder, o), what);
    let v = r.version.unwrap();
    assert!(r.skipped.is_empty() && v.added < 200_000, "{what}: stored again, {:?}", r.skipped);
    // the older version is still damaged
    good(open_at(archive, v.number, password).and_then(|a| a.check()), what);
    fs::remove_file(more).unwrap();
    save(archive, before);
}

/// What only a version had that is deleted goes with it, also in the middle of a piece of which all else is still needed. That it could be found by its fingerprint then is no reason to keep it.
#[test]
fn what_only_a_deleted_version_had() {
    let _alone = alone();
    let s = Scratch::new("gone-blocks");
    let (archive, mut desk) = (s.join("a.furl"), Desk::new(s.join("in"), "gone-blocks"));
    let (o, image) = (at_level(Level::Store), desk.folder.join("disk.img"));
    let as_it_was = desk.c.make(Kind::Random, 5_000_000);
    let blocks: Vec<Vec<u8>> = (0..10).map(|_| desk.c.make(Kind::Random, 1000)).collect();
    let mut changed = as_it_was.clone();
    for (i, block) in blocks.iter().enumerate() {
        changed[i * 500_000 + 123_456..][..1000].copy_from_slice(block);
    }
    let there = || {
        let all = load(&archive);
        blocks.iter().filter(|block| all.windows(32).any(|x| x == &block[500..532])).count()
    };
    for (data, count) in [(&as_it_was, 0), (&changed, 10), (&as_it_was, 10)] {
        desk.write(&image, data);
        desk.settle();
        good(keep(&archive, &desk.folder, &o), "a version");
        assert_eq!(there(), count);
    }
    let tree = desk.settle();
    good(drop_versions(&archive, &[1, 2], &o), "without the first two");
    assert_eq!(there(), 0, "blocks that only a deleted version had");
    is_as_it_was(&s, &archive, 3, "", &tree, "the last one");
}
/// Contents of packed files go with the last version that has them, and notes about other packed files can take their place. No fingerprint may tell of these contents any more then. Up to 1.7.1 they stayed, and when such contents came back the next version failed. With
/// more than 2 GB of new files, which nobody reads back, a file was damaged in it without a word. There are archives with such fingerprints and with such files, and if versions are deleted once more, the wrong place looks like any other. So here is, by hand, what 1.7.1 has made
/// of an archive, and the next version has to be right in spite of all that.
#[test]
fn contents_that_come_back() {
    let _alone = alone();
    let s = Scratch::new("come-back");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let (mut desk, o) = (Desk::new(folder.clone(), "come-back"), at_level(Level::Balanced));
    let next = |desk: &mut Desk, o: &CreateOptions, what: &str| {
        let tree = desk.settle();
        let v = good(keep(&archive, &folder, o), what).version.unwrap();
        is_as_it_was(&s, &archive, v.number, "", &tree, what);
        v
    };
    let by_hand = |change: &dyn Fn(&mut Vec<Group>, &mut Vec<Print>)| {
        let file = io::File::open_to_change(&archive, true).unwrap_or_else(|_| panic!("open"));
        let mut c = Container::of(file, "", None, Some(&VERSIONS), &never()).unwrap_or_else(|_| panic!("open"));
        let mut prints = Prints::load(&c).unwrap_or_else(|_| panic!("fingerprints")).own.all;
        let mut groups = std::mem::take(&mut c.index.groups);
        change(&mut groups, &mut prints);
        let old = c.book.as_deref().unwrap();
        let mut new = Book::new();
        let (versions, groups_there, scattered) = (Vec::new(), Vec::new(), Vec::new());
        new.ledger = Ledger { versions, groups: groups_there, scattered, ..old.ledger.clone() };
        let (file, pool) = (c.file.clone(), Pool::new(2).unwrap_or_else(|_| panic!("threads")));
        let write = |at: u64, data: &[u8]| Ok(file.write_at(at, data)?);
        let (at, serial) = (old.ledger.end, old.ledger.next_serial);
        let mut scribe = Scribe { write: &write, cipher: None, pool: &pool, at, serial };
        c.index.groups = groups.iter().map(Group::copy).collect();
        for (k, v) in old.versions.iter().enumerate() {
            let items = c.items_of(k).unwrap_or_else(|_| panic!("a list"));
            let v = Edition { by: 0x1_07_01, ..v.clone() };
            new.add(v, &items, None, &[], &mut scribe).unwrap_or_else(|_| panic!("a list"));
        }
        prints.sort_unstable_by_key(|p| p.at);
        new.ledger.prints = vec![scribe.put(&write_prints(&prints)).unwrap_or_else(|_| panic!("fingerprints"))];
        new.ledger.next_serial = scribe.serial;
        new.rewrite(scribe.at, &groups, &file, &None, &pool).unwrap_or_else(|_| panic!("a page"));
    };

    let said = |archive: &Path| fingerprints(archive, "").expect("fingerprints");

    // Packed in a way that takes many notes. The first one stays, the second one goes later, and some small ones go now.
    let packer = Packer { surprise: Some(12), ..Packer::usual(3) };
    let pack = |desk: &mut Desk, name: &str, data: &[u8]| {
        let stream = packer.pack(data, &mut desk.c.rng);
        let packed = Wrap::Zlib.around(&stream, data, &mut desk.c.rng);
        desk.write(&folder.join(name), packed);
    };
    for name in ["1 stays.z", "2 goes later.z"] {
        let data = desk.c.make(Kind::Text, 3_200_000);
        pack(&mut desk, name, &data);
    }
    let goes: Vec<Vec<u8>> = (0..10).map(|_| desk.c.make(Kind::Text, 66_000)).collect();
    for (i, data) in goes.iter().enumerate() {
        pack(&mut desk, &format!("3 goes {i}.z"), data);
    }
    let plain = desk.c.make(Kind::Text, 900_000);
    desk.write(&folder.join("plain.txt"), &plain);
    for (name, size) in [("goes later", 500_000), ("goes", 400_000)] {
        let noise = desk.c.make(Kind::Random, size);
        desk.write(&folder.join(name), noise);
    }
    next(&mut desk, &o, "all of them");
    let (before, wrong) = said(&archive);
    assert!(wrong.is_empty(), "{wrong:?}");
    (0..10).for_each(|i| fs::remove_file(folder.join(format!("3 goes {i}.z"))).unwrap());
    fs::remove_file(folder.join("goes")).unwrap();
    next(&mut desk, &o, "without the small ones");
    good(drop_versions(&archive, &[1], &o), "they go");
    let notes = || {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        let g = c.index.groups.iter().find(|g| !g.remakes.is_empty()).expect("nothing has been opened");
        (g.held + g.notes_begin(), g.held_end())
    };
    let (from, to) = notes();
    // of the first of the small ones, which takes less than the notes of each of the large ones
    let size = goes[0].len() as u64;
    let old: Vec<Print> = before.into_iter().filter(|p| from <= p.at && p.end() <= from + size).collect();
    let sizes: u64 = old.iter().map(|p| u64::from(p.size)).sum();
    assert!(
        sizes == size && 2 * size < to - from,
        "its contents did not lie where the notes are now, so this says nothing"
    );
    let (all, wrong) = said(&archive);
    assert!(wrong.is_empty() && old.iter().all(|p| !all.contains(p)), "{wrong:?}");

    // 1.7.1 has kept them. And now all of that comes back, packed and as it is, together with parts of another file.
    by_hand(&|_, prints| prints.extend(&old));
    assert_eq!(said(&archive).1.len(), old.len());
    ["2 goes later.z", "goes later"].iter().for_each(|name| fs::remove_file(folder.join(name)).unwrap());
    desk.write(&folder.join("again.txt"), goes.concat());
    pack(&mut desk, "again.z", &goes.concat());
    let part = [&plain[20_000..], b"and something new"].concat();
    desk.write(&folder.join("part.txt"), &part);
    pack(&mut desk, "part.z", &part);
    let v = next(&mut desk, &o, "all of that comes back");
    assert_eq!(v.number, 3);

    // More than 2 GB, and it was not noticed: a file has the notes in it, and so have the contents of another one.
    by_hand(&|groups, _| {
        let place = groups.iter().find(|g| g.start == 0).unwrap().held..groups[1].held;
        let g = groups.last_mut().unwrap();
        let (held, end) = (g.held as i64, g.raw_size);
        let is_large = |c: &Repeat| c.is_far() && c.size > size && place.contains(&((held + c.from) as u64));
        for is_content in [false, true] {
            let i = g.repeats.iter().position(|c| is_large(c) && (c.to >= end) == is_content);
            let c = g.repeats[i.expect("nothing is copied, so this says nothing")];
            g.repeats[i.unwrap()] = Repeat { from: from as i64 - held, size, ..c };
            let rest = Repeat { to: c.to + size, from: c.from + size as i64, size: c.size - size };
            g.repeats.insert(i.unwrap() + 1, rest);
        }
    });
    let damaged = || -> Vec<String> {
        let (a, there) = (good(open_at(&archive, 3, ""), "damaged"), files_in(&folder));
        let files = a.entries().iter().enumerate().filter(|(_, x)| !x.is_folder());
        let is_wrong = |i: usize, x: &Entry| a.read(i as u32, u64::MAX).ok().as_ref() != there.get(&x.path);
        files.filter(|(i, x)| is_wrong(*i, x)).map(|(_, x)| x.path.clone()).collect()
    };
    assert_eq!(damaged(), ["part.txt", "part.z"]);
    // Whoever deletes versions now takes that place for contents, because these files want it. The notes go further back, and up to 1.7.1 the first of them were written over others on that way.
    good(drop_versions(&archive, &[2], &o), "the second version goes");
    assert!(notes().0 >= from + size, "that group is not packed again, so this says nothing");
    assert_eq!(said(&archive).1, old);
    assert_eq!(damaged(), ["part.txt", "part.z"]);

    // As it was then: notes that do not fit any more, although every checksum is right.
    by_hand(&|groups, _| {
        let [first, second, ..] = &mut groups[0].remakes[..] else { panic!("one packed stream is not enough") };
        first.notes_size += 1;
        (second.notes, second.notes_size) = (second.notes + 1, second.notes_size - 1);
    });
    assert_eq!(damaged(), ["1 stays.z", "part.txt", "part.z"]);

    // The next one reads these again, although they have not changed, with everything else or without. One more could be damaged, as far as anybody can tell.
    let all = ["1 stays.z", "again.z", "part.txt", "part.z"];
    let (as_it_was, sizes) = (load(&archive), all.map(|x| load(folder.join(x)).len() as u64));
    next(&mut desk, &CreateOptions { read_all: true, ..o.clone() }, "all is read");
    save(&archive, &as_it_was);
    assert_eq!(next(&mut desk, &o, "only what may be damaged").read, sizes.iter().sum::<u64>());
    // The wrong fingerprints are still there. They do not hide the right ones that have come since, or the same would be stored again each time.
    assert!(old.iter().all(|p| said(&archive).0.contains(p)));
    desk.write(&folder.join("once more.txt"), [&goes[0][..], b"!"].concat());
    let v = next(&mut desk, &o, "the same once more");
    // if all of it was a single piece, that is another one now, and has nothing beside it that is known
    let most = if old.len() > 1 { 5000 } else { 20_000 };
    assert!(v.added < most, "{} bytes for what is there", v.added);
    // Two of them have the same name, size and date in an older version, but other contents. So they are read each time (`Twins`), until the last version with the damaged contents goes. The third one doesn't come out of that version at all, so it is only read once, like all others.
    let size_of = |names: &[&str]| names.iter().map(|x| load(folder.join(x)).len() as u64).sum::<u64>();
    assert_eq!(v.read, size_of(&["part.txt", "part.z", "once more.txt"]));
    good(drop_versions(&archive, &[3, 4], &o), "those with damaged files go");
    next(&mut desk, &o, "one that is only right");
    assert_eq!(next(&mut desk, &o, "nothing is damaged any more").read, 0);
}

/// Pages on which one number is as large as it can be, or nearly. What is added is there afterwards, or nothing has changed: no version may be made that nobody can read.
#[test]
fn numbers_at_their_limits() {
    let _alone = alone();
    let s = Scratch::new("limits");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let mut desk = Desk::new(folder.clone(), "limits");
    let options = at_level(Level::Fast);
    for i in 0..3 {
        let data = desk.c.make(Kind::Text, 30_000);
        desk.write(&folder.join(format!("{i}.txt")), &data);
        good(keep(&archive, &folder, &options), "a version");
    }
    let data = desk.c.make(Kind::Text, 30_000);
    desk.write(&folder.join("new.txt"), &data);
    save(s.join("more.txt"), "more");
    let sound = load(&archive);
    let ledger = {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        c.book.as_ref().unwrap().ledger.clone()
    };
    const MOST: u64 = 1 << 60;
    let at_the_limit = |l: &Ledger| -> Vec<(&str, bool, Ledger)> {
        let changed = |change: &dyn Fn(&mut Ledger)| {
            let mut l = l.clone();
            change(&mut l);
            l
        };
        vec![
            ("the usual numbers", true, l.clone()),
            ("the place of files", false, changed(&|l| l.stream = MOST)),
            ("the place of files, with some room", true, changed(&|l| l.stream = MOST - 1_000_000)),
            ("the place in memory", false, changed(&|l| l.held = MOST - 1)),
            ("the place in memory, with some room", true, changed(&|l| l.held = MOST - 1_000_000)),
            ("the number of the next version", false, changed(&|l| l.next_version = u32::MAX.into())),
            ("the number of the last but one", true, changed(&|l| l.next_version = u64::from(u32::MAX) - 1)),
            ("the number of the next sheet", false, changed(&|l| l.next_serial = u64::MAX)),
            ("the number of the next sheet, with some room", true, changed(&|l| l.next_serial = u64::MAX - 100)),
            ("the number of the page", false, changed(&|l| l.count = u64::MAX)),
            ("the number of the page, with some room", true, changed(&|l| l.count = u64::MAX - 100)),
        ]
    };
    for (what, has_room, ledger) in at_the_limit(&ledger) {
        let header = sound.first_chunk::<HEADER_SIZE>().unwrap();
        let page = |l: &Ledger| l.page(header, None).unwrap_or_else(|_| panic!("a page"));
        let mut bytes = sound.clone();
        let place = ledger.place() as usize;
        bytes[3 * PAGE - place..][..PAGE].copy_from_slice(&page(&Ledger::new()));
        bytes[place..][..PAGE].copy_from_slice(&page(&ledger));
        let add = UpdateRequest { add: vec![s.join("more.txt").into()], ..Default::default() };
        let ways: [(&str, &dyn Fn() -> Result<Stats>, &[u32]); 3] = [
            ("another version", &|| keep(&archive, &folder, &options), &[1, 2, 3]),
            ("a change", &|| change(&archive, &add, &options), &[1, 2, 3]),
            ("without a version", &|| drop_versions(&archive, &[2], &options), &[1, 3]),
        ];
        for (how, go_on, old) in ways {
            save(&archive, &bytes);
            assert_eq!(good(open_with(&archive, ""), what).info().versions.len(), 3, "{what}");
            let r = go_on();
            let a = good(open_with(&archive, ""), &format!("{what}, {how}"));
            good(a.check(), &format!("{what}, {how}"));
            let mut numbers: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
            match r {
                Ok(_) => {
                    numbers.retain(|n| *n <= 3);
                    let is_more = a.info().versions.len() == numbers.len() + usize::from(old.len() == 3);
                    assert!(numbers == old && is_more, "{what}, {how}: {:?}", a.info().versions);
                }
                Err(e) => {
                    assert!(!has_room && e.code == Errc::Corrupt && !e.is_internal(), "{what}, {how}: {e:?}");
                    assert_eq!(numbers, [1, 2, 3], "{what}, {how}");
                }
            }
            drop(a);
            for (n, count) in [(1, 1), (3, 3)] {
                let a = good(open_at(&archive, n, ""), &format!("{what}, {how}: version {n}"));
                good(a.check(), &format!("{what}, {how}: version {n}"));
                assert_eq!(a.info().files, count, "{what}, {how}: version {n}");
            }
        }
    }
}

/// What a new version has in common with older ones is copied from there. If that is damaged, and there was too much of it to look at before, reading back the new files still finds it, and nothing changes. That is neither a mistake of Furl nor of the disk.
#[test]
fn a_new_version_of_what_is_damaged() {
    let _alone = alone();
    let s = Scratch::new("damaged-before");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let mut desk = Desk::new(folder.clone(), "damaged-before");
    let old = desk.c.make(Kind::Random, 3_000_000);
    desk.write(&folder.join("old"), &old);
    let options = at_level(Level::Balanced);
    good(keep(&archive, &folder, &options), "first");
    let sound = load(&archive);
    let place =
        sound.windows(64).position(|x| *x == old[1_500_000..1_500_064]).expect("it does not lie there as it is");
    let new = [&desk.c.make(Kind::Text, 100_000)[..], &old[500_000..2_500_000], b"the end"].concat();
    desk.write(&folder.join("new"), &new);
    good(keep(&archive, &folder, &options), "sound");
    assert!(load(&archive).len() < sound.len() + 500_000, "nothing is copied, so this says nothing");
    let mut bad = sound.clone();
    bad[place] ^= 1;
    save(&archive, &bad);
    // enough for the new file, and not for what it takes from there
    let most = ReadAtMost::bytes(2_500_000);
    let e = fails(keep(&archive, &folder, &options), Errc::Corrupt, "damaged before");
    assert!(!e.is_internal(), "{e}");
    assert!(load(&archive)[..] == bad[..], "the archive is not what it was");
    drop(most);
    good(keep(&archive, &folder, &options), "and with more time");
    assert_eq!(good(open_at(&archive, 2, "").and_then(|a| a.whole(0)), "the new one"), new);
}

/// The page that says that nobody has written a state there so far, as Furl writes it for this archive.
fn page_of_nothing(header: &[u8], password: &str) -> Vec<u8> {
    let header: &[u8; HEADER_SIZE] = header.first_chunk().unwrap();
    Ledger::new().page(header, key_of(header, password).as_ref()).unwrap_or_else(|_| panic!("a page")).to_vec()
}
fn key_of(header: &[u8; HEADER_SIZE], password: &str) -> Option<Cipher> {
    let (salt, rounds) = (header[40..56].try_into().unwrap(), u32::from_le_bytes(header[12..16].try_into().unwrap()));
    (!password.is_empty()).then(|| Cipher::new(password, salt, rounds).unwrap_or_else(|_| panic!("a key")))
}
/// Gives a page a checksum that is right.
fn seal_page(page: &mut [u8]) {
    let check = hash_leaf(&page[8..], 0);
    page[..8].copy_from_slice(&check.to_le_bytes());
}

/// Whatever becomes of the newest page of an archive with versions: the state before counts, Furl says that there was a newer one, in one message, the next version puts that right and gets a number of its own. If only
/// the older page is not right, nobody needs to know, unless somebody has changed it. With and without a password, in an archive of this version that has one version or two before, and in one of version 4 that has
/// been changed once: its header and its newest page are of this one, the older page is not.
#[test]
fn newest_pages_that_are_not_right() {
    const HEADER: usize = HEADER_SIZE;
    const PAGE: usize = 4096;
    #[derive(Clone, Copy, PartialEq)]
    enum Then {
        /// The newest version is gone, and Furl says so.
        Lost,
        /// All versions are there, but somebody has changed the file, and nobody can say what it was.
        Told,
        /// The same, and both pages are where they do not belong.
        Moved,
        Good,
        Refused,
    }
    use Then::*;
    let _alone = alone();
    let (s, mut c) = (Scratch::new("newest-page"), Content::new("newest-page"));
    let number = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let older = [("", Some("1.5.0-2-versions"), 0), ("secret", Some("1.5.0-3-versions-secret"), 0)];
    // the second version is written where a page lies that says that there is none
    let own = [("", None, 1), ("secret", None, 1), ("", None, 2), ("secret", None, 2)];
    for (password, from, versions_before) in own.into_iter().chain(older) {
        let name = format!("{from:?} with {password:?}, {versions_before} before");
        let archive = s.join("a.furl");
        fs::remove_file(&archive).ok();
        let options = CreateOptions { password: password.into(), level: Level::Fast, ..Default::default() };
        let folder = s.fresh();
        let keep = |archive: &Path| keep(archive, &folder, &options);
        match from {
            Some(old) => save(&archive, load(format!("tests/released/{old}.furl"))),
            None => {
                for i in 0..versions_before {
                    save(folder.join(format!("{i}")), c.make(Kind::Text, 50_000));
                    good(keep(&archive), &name);
                }
            }
        }
        let before = load(&archive);
        save(folder.join("one more"), c.make(Kind::Random, 50_000));
        good(keep(&archive), &name);
        let after = load(&archive);
        let (new, old) =
            if number(&after, PAGE + 8) > number(&after, 2 * PAGE + 8) { (PAGE, 2 * PAGE) } else { (2 * PAGE, PAGE) };
        assert!(after[new..new + PAGE] != before[new..new + PAGE] && after[old..old + PAGE] == before[old..old + PAGE]);
        // another one with the same password and as many pages
        let other = s.join("other.furl");
        fs::remove_file(&other).ok();
        for _ in 0..number(&after, new + 8) {
            good(keep(&other), &name);
        }
        let other = load(&other);
        let versions = |a: &dyn Archive| a.info().versions.iter().map(|v| v.number).collect::<Vec<_>>();
        let all = versions(&*good(open_with(&archive, password), &name));
        let (last, earlier) = all.split_last().unwrap();

        let mut cases: Vec<(String, Vec<u8>, Then)> = Vec::new();
        let mut add = |then: Then, what: &str, change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = after.clone();
            change(&mut bytes);
            cases.push((format!("{name}, {what}"), bytes, then));
        };
        for at in [0, 8, 15, 16, 20, 100, PAGE - HEADER, PAGE - 1] {
            add(Lost, &format!("a wrong bit at {at}"), &|b| b[new + at] ^= 4);
        }
        add(Lost, "zeros", &|b| b[new..new + PAGE].fill(0));
        add(Lost, "something else", &|b| {
            b[new..new + PAGE].iter_mut().enumerate().for_each(|(i, x)| *x = (i * 7 % 251) as u8)
        });
        add(Lost, "some of the page before", &|b| b[new + 24..new + 90].copy_from_slice(&before[new + 24..new + 90]));
        add(Lost, "what is new is cut off", &|b| b.truncate(before.len() + 100));
        add(Lost, "what is new is something else", &|b| b[before.len()..].fill(1));
        add(Lost, "nothing but a copy of the header", &|b| b[new..new + PAGE - HEADER].fill(0));
        add(Lost, "zeros, and something else where the copy goes", &|b| {
            b[new..new + PAGE - HEADER].fill(0);
            b[new + PAGE - HEADER..new + PAGE].fill(7);
        });
        // every state has its place, by its count
        add(Lost, "the older page once more", &|b| b.copy_within(old..old + PAGE, new));
        add(Lost, "the page of another archive", &|b| b[new..new + PAGE].copy_from_slice(&other[new..new + PAGE]));
        // it says that there is no state, and has one all the same
        add(Lost, "no count at all", &|b| {
            b[new + 8..new + 16].fill(0);
            seal_page(&mut b[new..new + PAGE]);
        });
        if !password.is_empty() {
            // the page as it is, but for something that somebody has done to it, with a checksum that is right again
            let changes: [(&str, &dyn Fn(&mut [u8])); 5] = [
                ("another count", &|p| p[8] ^= 64),
                ("the highest count", &|p| p[8..16].fill(0xff)),
                ("other contents", &|p| p[30] ^= 1),
                ("no copy", &|p| p[PAGE - HEADER..].fill(0)),
                ("a page of nothing that is not encrypted", &|p| {
                    let made_up = page_of_nothing(&p[PAGE - HEADER..], "");
                    p.copy_from_slice(&made_up);
                }),
            ];
            for (what, change) in changes {
                add(Lost, what, &|b| {
                    change(&mut b[new..new + PAGE]);
                    seal_page(&mut b[new..new + PAGE]);
                });
            }
            add(Told, "the older page is another one", &|b| {
                b[old + 30] ^= 1;
                seal_page(&mut b[old..old + PAGE]);
            });
        }
        add(Moved, "the pages have changed places", &|b| {
            let (one, two) = b[PAGE..3 * PAGE].split_at_mut(PAGE);
            one.swap_with_slice(two);
        });
        add(Good, "as it was", &|_| ());
        add(Good, "the older page is damaged", &|b| b[old + 30] ^= 1);
        add(Good, "the older page is gone", &|b| b[old..old + PAGE].fill(0));
        add(Good, "the older page has only a copy", &|b| b[old..old + PAGE - HEADER].fill(0));
        for (what, size) in [("both pages", after.len()), ("no pages", PAGE), ("half a page", PAGE + 100)] {
            add(Refused, what, &|b| {
                (b[old + 30], b[new + 30]) = (b[old + 30] ^ 1, b[new + 30] ^ 1);
                b.truncate(size);
            });
        }
        side_by_side(&cases, |(what, bytes, then)| {
            let bad = s.fresh().join("bad.furl");
            save(&bad, bytes);
            let a = open_with(&bad, password);
            if *then == Refused {
                fails(a.map(drop), Errc::Corrupt, what);
                return;
            }
            let a = good(a, what);
            let is_good = *then == Good;
            assert_eq!(
                (a.info().damaged, !a.info().flaw.is_empty()),
                (!is_good, !is_good),
                "{what}: {}",
                a.info().flaw
            );
            assert_eq!(versions(&*a), if *then == Lost { earlier } else { &all[..] }, "{what}");
            assert_eq!(a.check().err().map(|e| e.code), (!is_good).then_some(Errc::Corrupt), "{what}");
            drop(a);
            let r = good(keep(&bad), what);
            assert_eq!((r.stale.is_some(), r.skipped.len()), (!is_good, usize::from(!is_good)), "{what}");
            assert!(r.version.unwrap().number > *last, "{what}: a number that another version may have had");
            let mut there = all.len() + usize::from(*then != Lost);
            if *then == Moved {
                // the first one only takes the place of one of them
                good(keep(&bad), what);
                there += 1;
            }
            let a = good(open_with(&bad, password), what);
            assert!(!a.info().damaged && versions(&*a).len() == there, "{what}: it is not put right");
            good(a.check(), what);
            drop(a);
            remove_all(bad.parent().unwrap()).unwrap();
        });
    }
}

/// An archive of 1.5 whose newest page was damaged before this Furl has seen it: whoever changes it writes the header once more, and that needs just the place of this page. The loss is told until a new version is there, also if the
/// change breaks off, and no version is lost besides the one that nobody could read.
#[test]
fn an_older_archive_whose_newest_page_is_not_right() {
    const PAGE: usize = 4096;
    let _alone = alone();
    let s = Scratch::new("older-damaged");
    let number = |b: &[u8], at: usize| u64::from_le_bytes(b[at..at + 8].try_into().unwrap());
    let archives = [("1.5.0-2-versions", ""), ("1.5.0-3-versions-secret", "secret"), ("1.5.2-2-notes", "")];
    for ((name, password), zeros) in archives.into_iter().flat_map(|x| [(x, false), (x, true)]) {
        let archive = s.join(format!("{name}.furl"));
        let mut bytes = load(format!("tests/released/{name}.furl"));
        let new = if number(&bytes, PAGE + 8) > number(&bytes, 2 * PAGE + 8) { PAGE } else { 2 * PAGE };
        save(&archive, &bytes);
        let versions = || {
            let a = good(open_with(&archive, password), name);
            (a.info().versions.iter().map(|v| v.number).collect::<Vec<_>>(), a.info().flaw.clone())
        };
        let all = versions().0;
        if zeros {
            bytes[new..new + PAGE].fill(0);
        } else {
            bytes[new + 40] ^= 1;
        }
        save(&archive, &bytes);
        let (left, flaw) = versions();
        assert!(bytes[7] == 4 && left.len() <= all.len(), "{name}: {left:?}");
        // When versions have gone both pages tell the same in the end. If one of them is full of zeros then, nothing says that it was the newer one, and nobody misses anything.
        let is_told = flaw.contains("latest changes");
        assert!(is_told || zeros && left == all, "{name}: {left:?}, {flaw}");
        let options = CreateOptions { password: password.into(), level: Level::Fast, ..Default::default() };
        let request = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
        let r = good(update(&archive, &request, &options, NO_PROGRESS, &never()), name);
        assert_eq!(r.stale.is_some(), is_told, "{name}: earlier versions have to stay");
        let next = r.version.unwrap().number;
        assert!(next > *all.iter().max().unwrap(), "{name}: {next} may have been the number of another version");
        assert_eq!(load(&archive)[7], 5, "{name}");
        let (now, flaw) = versions();
        assert!(flaw.is_empty() && now == [&left[..], &[next]].concat(), "{name}: {now:?}, {flaw}");
        for n in now {
            good(good(open_at(&archive, n, password), name).check(), name);
        }
    }
}

/// An archive to which somebody finishes adding a version while it is being opened: the pages are new already, and whoever has asked for the size before that has the old one.
struct Growing {
    before: Vec<u8>,
    after: Vec<u8>,
    /// Whoever comes first gets pages of which only so many bytes are new.
    torn: Option<usize>,
    pages_read: AtomicUsize,
}
impl Growing {
    fn new(before: &[u8], after: &[u8], torn: Option<usize>) -> Arc<Self> {
        Arc::new(Self { before: before.into(), after: after.into(), torn, pages_read: 0.into() })
    }
}
impl MadeUp for Growing {
    fn size(&self) -> u64 {
        if self.pages_read.load(Relaxed) == 0 { self.before.len() as u64 } else { self.after.len() as u64 }
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let n = self.after.len().saturating_sub(offset as usize).min(to.len());
        to[..n].copy_from_slice(&self.after[offset as usize..][..n]);
        if offset == PAGE as u64
            && n == 2 * PAGE
            && self.pages_read.fetch_add(1, Relaxed) == 0
            && let Some(new) = self.torn
        {
            for page in [0, PAGE] {
                to[page + new..page + PAGE].copy_from_slice(&self.before[PAGE + page + new..][..PAGE - new]);
            }
        }
        Ok(n)
    }
    fn is_still(&self) -> bool {
        false
    }
}
/// The count on a page.
fn number_on(archive: &[u8], page: usize) -> u64 {
    u64::from_le_bytes(archive[page + 8..page + 16].try_into().unwrap())
}
/// Whoever opens an archive just when a version is finished sees the new one, and hears nothing of damage. Up to Furl 1.7.2 he heard of some, and with a password nearly every time.
#[test]
fn a_version_is_finished_while_somebody_opens_the_archive() {
    let _one = alone();
    let s = Scratch::new("grows");
    let folder = s.join("in");
    some_files(&folder, &mut Content::new("grows"), 5, 20_000);
    for password in ["", "secret"] {
        let options = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        let [archive, there] = ["a", "there"].map(|x| s.join(format!("{x}{password}.furl")));
        good(keep(&archive, &folder, &options), "the first version");
        for number in 2..=3 {
            let before = load(&archive);
            save(folder.join("new.txt"), format!("version {number}"));
            good(keep(&archive, &folder, &options), "a version");
            let after = load(&archive);
            for torn in [None, Some(8), Some(16), Some(40), Some(PAGE - HEADER_SIZE)] {
                let what = format!("version {number}, password {password:?}, torn {torn:?}");
                let grows = || mount(&there, Growing::new(&before, &after, torn));
                let see = |a: Result<Box<dyn Archive>>| {
                    let a = good(a, &what);
                    let i = a.info();
                    let there = (i.version, i.versions.len(), i.damaged, &i.flaw[..]);
                    assert_eq!(there, (number, number as usize, false, ""), "{what}");
                    good(a.check(), &what);
                };
                grows();
                see(open_with(&there, password));
                grows();
                see(look_into(&there, password, &never()));
                grows();
                see(open_at(&there, number, password));
                grows();
                assert!(!ends_early(&there, &never()), "{what}: nothing is missing");
                unmount(&there);
            }
        }
        // A page that is damaged stays that. There is one more look, and nobody waits for more.
        let mut bytes = load(&archive);
        let newest = if number_on(&bytes, PAGE) > number_on(&bytes, 2 * PAGE) { PAGE } else { 2 * PAGE };
        bytes[newest + 30] ^= 1;
        let damaged = Growing::new(&bytes, &bytes, None);
        mount(&there, damaged.clone());
        let a = good(open_with(&there, password), "the version before");
        assert_eq!((a.info().version, a.info().damaged), (2, true));
        assert_eq!(damaged.pages_read.load(Relaxed), 2);
        unmount(&there);
    }
}
/// Several of them add versions to one archive, and others open it all the time. Nobody takes a good version for damaged. Whoever adds one would write over it then.
#[test]
fn many_add_versions_at_the_same_time() {
    let _one = alone();
    let s = Scratch::new("many add");
    for password in ["", "secret"] {
        let options = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        let archive = s.join(format!("a{password}.furl"));
        let in_use = |e: &Error| e.code == Errc::AccessDenied && IN_USE.contains(&e.os_code);
        let first = s.join("first");
        save(first.join("who.txt"), "the first");
        good(keep(&archive, &first, &options), "the first version");
        let (made, is_over) = (Mutex::new(BTreeMap::new()), AtomicBool::new(false));
        std::thread::scope(|scope| {
            let add = |who: usize| {
                let folder = s.join(format!("{who}{password}/first"));
                for n in 0..12 {
                    let text = format!("{n} by {who}\n").repeat(1 + 500 * who);
                    save(folder.join("who.txt"), &text);
                    let stats = loop {
                        match keep(&archive, &folder, &options) {
                            Err(e) if in_use(&e) => std::thread::yield_now(),
                            stats => break good(stats, "a version"),
                        }
                    };
                    assert!(stats.skipped.is_empty() && stats.stale.is_none(), "{:?}", stats.skipped);
                    let number = stats.version.unwrap().number;
                    assert!(made.lock().unwrap().insert(number, text).is_none(), "{number} twice");
                }
            };
            let adds: Vec<_> = (0..4).map(|who| scope.spawn(move || add(who))).collect();
            for _ in 0..2 {
                scope.spawn(|| {
                    while !is_over.load(Relaxed) {
                        let there = made.lock().unwrap().last_key_value().map_or(1, |x| *x.0);
                        let a = good(open_with(&archive, password), "open");
                        assert!(!a.info().damaged && a.info().version >= there, "{}", a.info().flaw);
                    }
                });
            }
            let done: Vec<_> = adds.into_iter().map(|x| x.join()).collect();
            is_over.store(true, Relaxed);
            done.into_iter().for_each(|x| x.unwrap());
        });
        let made = made.into_inner().unwrap();
        assert!(made.keys().copied().eq(2..=49), "{:?}", made.keys());
        for (number, text) in made {
            let to = s.fresh();
            let a = good(open_at(&archive, number, password), "a version");
            assert!(good(a.extract_all(&to), "extract").skipped.is_empty());
            assert!(files_in(&to).values().eq([text.as_bytes()]), "version {number}");
        }
    }
}

/// Where the page of its second version is going to be, a new archive has one that says that there is none so far. So nobody takes a second version whose page is lost for one that never came to its end, or gives its number to
/// another one. Archives of version 4 have zeros there: they only tell that something is wrong if there is something behind the first version.
#[test]
fn a_second_version_that_is_lost() {
    const PAGE: usize = 4096;
    let _alone = alone();
    let s = Scratch::new("second-version");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let try_it = |what: &str, password: &str, bytes: &[u8], there: usize, is_lost: bool| {
        let what = format!("{what}, password {password:?}");
        save(&archive, bytes);
        let a = good(open_with(&archive, password), &what);
        let last = a.info().version;
        assert_eq!((a.info().versions.len(), a.info().damaged), (there, is_lost), "{what}: {}", a.info().flaw);
        assert_eq!(a.check().is_err(), is_lost, "{what}");
        drop(a);
        // the next one puts it right, and leaves out the number that the lost one had
        let options = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        let r = good(keep(&archive, &folder, &options), &what);
        let next = last + 1 + u32::from(is_lost);
        assert_eq!((r.version.unwrap().number, r.stale.is_some()), (next, is_lost), "{what}");
        let a = good(open_with(&archive, password), &what);
        assert!(!a.info().damaged && a.info().versions.len() == there + 1, "{what}: {}", a.info().flaw);
        good(a.check(), &what);
    };
    for password in ["", "secret"] {
        let options = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        fs::remove_file(&archive).ok();
        save(folder.join("one"), "one");
        good(keep(&archive, &folder, &options), "first");
        let first = load(&archive);
        let page = &first[PAGE..2 * PAGE];
        assert!(page[..8] == hash_leaf(&page[8..], 0).to_le_bytes() && page[8..16] == [0; 8], "there is no such page");
        save(folder.join("two"), "two");
        good(keep(&archive, &folder, &options), "second");
        let second = load(&archive);
        let without = |of: &[u8], page: usize| {
            let mut bytes = of.to_vec();
            bytes[page * PAGE..][..PAGE].fill(0);
            bytes
        };
        try_it("as it was", password, &first, 1, false);
        try_it("with a second one", password, &second, 2, false);
        try_it("a second one that broke off", password, &[&first, &second[first.len()..]].concat(), 1, false);
        try_it("a second one without its page", password, &without(&second, 1), 1, true);
        // that page has nothing to say but that there is no other
        try_it("without the page for the second", password, &without(&first, 1), 1, false);
        // and is nothing to go back to
        for bytes in [without(&first, 2), without(&without(&second, 1), 2)] {
            save(&archive, bytes);
            fails(open_with(&archive, password).map(drop), Errc::Corrupt, "without the first page");
        }
    }
    let older = load("tests/released/1.5.0-2-image.furl");
    assert!(older[7] == 4 && older[PAGE..2 * PAGE] == [0; PAGE], "it has a second page");
    try_it("of version 4", "", &older, 1, false);
    try_it("of version 4, and something behind it", "", &[&older[..], &[1; 5000]].concat(), 1, true);
}

/// A page that is encrypted knows the header of its archive. Whoever does not have the password cannot give it another one, or have it pass for a page of an older version, which knows none.
/// A page that Furl 1.5 has written goes on counting until the next one is there.
#[test]
fn pages_know_their_header() {
    const HEADER: usize = 64;
    const PAGE: usize = 4096;
    let _alone = alone();
    let s = Scratch::new("pages");
    let archive = s.join("a.furl");
    let options = CreateOptions { password: "secret".into(), level: Level::Fast, ..Default::default() };
    let before = load("tests/released/1.5.0-3-versions-secret.furl");
    save(&archive, &before);
    let request = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
    good(update(&archive, &request, &options, NO_PROGRESS, &never()), "change");
    let after = load(&archive);
    let new = [PAGE, 2 * PAGE].into_iter().find(|&at| after[at..at + PAGE] != before[at..at + PAGE]).unwrap();
    let old = 3 * PAGE - new;
    let seal = |b: &mut [u8], from: usize, to: usize, at: usize| {
        let check = hash_leaf(&b[from..to], 0);
        b[at..at + 8].copy_from_slice(&check.to_le_bytes());
    };
    let versions = |what: &str, change: &dyn Fn(&mut Vec<u8>)| {
        let mut bytes = after.clone();
        change(&mut bytes);
        seal(&mut bytes, 0, 56, 56);
        seal(&mut bytes, new + 8, new + PAGE, new);
        save(&archive, bytes);
        open_with(&archive, "secret")
            .map(|a| (a.info().versions.len(), a.info().damaged))
            .map_err(|e| (e.code, what.to_string()))
    };
    let count = versions("as it was", &|_| ()).unwrap().0;
    let copy = new + PAGE - HEADER;
    // without the older page nothing else can count
    for (what, alone) in [("both pages", false), ("one page", true)] {
        let changed = |name: &str, change: &dyn Fn(&mut Vec<u8>)| {
            let r = versions(&format!("{what}, {name}"), &|b| {
                change(b);
                if alone {
                    b[old..old + PAGE].fill(0);
                }
            });
            // the page before still counts, as it was made by a Furl whose pages know nothing of a header, but Furl says that something is wrong
            assert!(
                if alone { r.is_err() } else { r.as_ref().is_ok_and(|x| x.0 < count && x.1) },
                "{what}, {name}: {r:?}"
            );
        };
        changed("no copy", &|b| b[copy..copy + HEADER].fill(0));
        // version 4 did not say which Furl it was
        let as_older = |header: &mut [u8]| {
            header[7] = 4;
            header[9..12].fill(0);
        };
        changed("another copy", &|b| {
            as_older(&mut b[copy..copy + HEADER]);
            seal(b, copy, copy + 56, copy + 56);
        });
        changed("an older header", &|b| as_older(b));
    }
    // Power that fails is no damage: nobody has written the page of this version so far, the older one is there, and the header is the newer one already. But zeros are.
    for (page, is_damaged) in [(page_of_nothing(&after, "secret"), false), (vec![0; PAGE], true)] {
        let mut half = after.clone();
        half[new..new + PAGE].copy_from_slice(&page);
        save(&archive, half);
        let a = good(open_with(&archive, "secret"), "the older page");
        assert_eq!((a.info().versions.len(), a.info().damaged), (count - 1, is_damaged));
    }
}

/// Pages say what the archive has already, so that nothing is stored twice. If one of them is damaged, all versions are still there, and another one can be added and an old one deleted.
#[test]
fn damaged_lists_of_what_is_there() {
    let _alone = alone();
    let s = Scratch::new("damaged-lists");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let mut c = Content::new("damaged-lists");
    let mut trees = Vec::new();
    // the first one has so much more that the others get pages of their own
    for (i, size) in [6_000_000, 900_000, 90_000].into_iter().enumerate() {
        save(folder.join(format!("{i}.bin")), c.make(Kind::Random, size));
        good(keep(&archive, &folder, &at_level(Level::Balanced)), "a version");
        trees.push(files_in(&folder));
    }
    let lists = || -> Vec<usize> {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        c.book.as_ref().unwrap().ledger.prints.iter().map(|x| (x.at + x.size / 2) as usize).collect()
    };
    let (whole, places) = (load(&archive), lists());
    assert!(places.len() > 1, "only {} pages", places.len());
    save(folder.join("new.bin"), c.make(Kind::Random, 150_000));
    trees.push(files_in(&folder));
    let all = [&places[..], &[0]].concat(); // and then all of them at once
    for at in all {
        let mut b = whole.clone();
        places.iter().filter(|&&x| at == 0 || at == x).for_each(|&x| b[x] ^= 4);
        for forgets in [false, true] {
            let what = format!("byte {at} of {}, an old version goes: {forgets}", whole.len());
            save(&archive, &b);
            let want = if forgets {
                good(drop_versions(&archive, &[1], &CreateOptions::default()), &what);
                2..4
            } else {
                good(keep(&archive, &folder, &at_level(Level::Balanced)), &what);
                1..5
            };
            let a = good(open_with(&archive, ""), &what);
            assert!(a.info().versions.iter().map(|v| v.number).eq(want.clone()), "{what}: {:?}", a.info().versions);
            good(a.check(), &what);
            for number in want {
                let to = s.fresh();
                good(open_at(&archive, number, "").and_then(|a| a.extract_all(&to)), &what);
                assert!(files_in(&to) == trees[number as usize - 1], "{what}: version {number} is not as it was");
                remove_all(&to).unwrap();
            }
            // what the other pages say still counts
            let before = fs::metadata(&archive).unwrap().len();
            let known = trees[2]["1.bin"].clone();
            save(folder.join("again.bin"), [&b"moved"[..], &known].concat());
            good(keep(&archive, &folder, &at_level(Level::Balanced)), &what);
            let grown = fs::metadata(&archive).unwrap().len() - before;
            let is_known = at != 0 && at != places[1];
            assert!(is_known == (grown < 500_000 + if forgets { 150_000 } else { 0 }), "{what}: {grown} bytes more");
            fs::remove_file(folder.join("again.bin")).unwrap();
        }
    }
}

/// The same contents can have one name in one version and another one in the next, and then both of them. In the archive they lie at one place, and only one file of a version can have that.
#[test]
fn names_that_come_back() {
    let _alone = alone();
    let s = Scratch::new("names-come-back");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let mut c = Content::new("names-come-back");
    // a small one, and one that has fingerprints
    let data = [c.make(Kind::Text, 40_000), c.make(Kind::Code, 400_000)];
    let mut desk = Desk::new(folder.clone(), "names-come-back");
    let name = |i: usize, name: &str| folder.join(format!("{name} {i}"));
    for (i, data) in data.iter().enumerate() {
        desk.write(&name(i, "sub/old"), data);
        desk.write(&name(i, "other"), format!("something else {i}"));
    }
    let inputs = [Input::from(folder.join("sub")), folder.join("other 0").into(), folder.join("other 1").into()];
    let new = [Input::from(folder.join("new 0")), folder.join("new 1").into()];
    let keep = |inputs: &[Input], what: &str| {
        let r = good(snapshot(&archive, inputs, &at_level(Level::Balanced), NO_PROGRESS, &never()), what);
        let a = good(open_with(&archive, ""), what);
        good(a.check(), what);
        let to = s.fresh();
        good(a.extract_all(&to), what);
        (r, files_in(&to))
    };
    let all = |names: &[&str]| -> Files {
        let one = |name: &str, i: usize| {
            (
                format!("{name} {i}"),
                if name == "other" { format!("something else {i}").into_bytes() } else { data[i].clone() },
            )
        };
        names.iter().flat_map(|name| [one(name, 0), one(name, 1)]).collect()
    };
    for (way, what) in
        ["renamed, and copied back", "copied back while the new one is out of reach", "copied back into what stays"]
            .iter()
            .enumerate()
    {
        _ = fs::remove_file(&archive);
        same_files(&keep(&inputs, what).1, &all(&["sub/old", "other"]), what);
        for i in 0..2 {
            fs::rename(name(i, "sub/old"), name(i, "new")).unwrap(); // with its date
        }
        let both = [&inputs[..], &new[..]].concat();
        same_files(&keep(&both, what).1, &all(&["new", "other"]), what);
        let before = fs::metadata(&archive).unwrap().len();
        // a copy has the date of the original
        for i in 0..2 {
            save(name(i, "sub/old"), &data[i]);
            let date = fs::metadata(name(i, "new")).unwrap().modified().unwrap();
            fs::File::options().write(true).open(name(i, "sub/old")).unwrap().set_modified(date).unwrap();
        }
        let now = match way {
            0 => keep(&both, what).1,
            1 => {
                (0..2).for_each(|i| fs::rename(name(i, "new"), s.join(format!("away {i}"))).unwrap());
                let (r, now) = keep(&both, what);
                assert!(r.stale.is_some(), "{what}");
                (0..2).for_each(|i| fs::rename(s.join(format!("away {i}")), name(i, "new")).unwrap());
                now
            }
            _ => {
                let add = UpdateRequest { add: vec![folder.join("sub").into()], ..Default::default() };
                good(update(&archive, &add, &at_level(Level::Balanced), NO_PROGRESS, &never()), what);
                let to = s.fresh();
                good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
                files_in(&to)
            }
        };
        same_files(&now, &all(&["sub/old", "new", "other"]), what);
        let grown = fs::metadata(&archive).unwrap().len() - before;
        assert!(grown < 1000, "{what}: {grown} bytes more for what is in there already");
        (0..2).for_each(|i| fs::remove_file(name(i, "new")).unwrap());
    }
}
/// The listing of a folder breaks off in the middle, as when a connection is lost. Nobody knows what else is in there, so nothing in it has been deleted, and no version may go now. What is new is only in
/// the next version if somebody has seen it. In which order folders are listed is up to the disk.
#[test]
fn a_listing_that_breaks_off() {
    let _alone = alone();
    let old = files(
        ["a", "b", "k", "y", "z", "deep/er/x", "deep/one"]
            .map(|name| (format!("in/{name}"), format!("the old {name}"))),
    );
    for (broken, folder) in [("k", "in"), ("one", "in/deep"), ("er", "in/deep")] {
        for ordinary in [false, true] {
            let what = format!("at {broken}, ordinary: {ordinary}");
            let s = Scratch::new("breaks-off");
            let (archive, input) = (s.join("v.furl"), [Input::from(s.join("in"))]);
            old.iter().for_each(|(name, data)| save(s.join(name), data));
            let o = at_level(Level::Fast);
            good(
                if ordinary {
                    make(&archive, &input, &o)
                } else {
                    snapshot(&archive, &input, &o, NO_PROGRESS, &never())
                },
                &what,
            );
            // some come, some go, some change
            for name in ["c", "x", "deep/new"] {
                save(s.join("in").join(name), "new");
            }
            for name in ["b", "y", "deep/er/x"] {
                fs::remove_file(s.join("in").join(name)).unwrap();
            }
            save(s.join("in/a"), "a has changed");
            save(s.join("in/z"), "z has changed");
            let now =
                files_in(&s.join("in")).into_iter().map(|(name, data)| (format!("in/{name}"), data)).collect::<Files>();
            let contents = |number: u32| {
                let to = s.fresh();
                good(good(open_at(&archive, number, ""), &what).extract_all(&to), &what);
                files_in(&to)
            };
            let listing = BrokenListing::at(broken);
            let r = good(snapshot(&archive, &input, &o, NO_PROGRESS, &never()), &what);
            drop(listing);
            let told: Vec<&Path> = r.skipped.iter().map(|x| &*x.path).collect();
            assert_eq!(told, [s.join(folder)], "{what}: {:?}", r.skipped);
            assert_eq!(r.stale, Some(s.join(folder)), "{what}: versions could go now");
            same_files(&contents(1), &old, &what);
            let there = contents(2);
            for (name, data) in &there {
                assert!([old.get(name), now.get(name)].contains(&Some(data)), "{what}: where does {name} come from?");
            }
            for name in old.keys() {
                let is_known = !name.starts_with(&format!("{folder}/"));
                let is_gone = is_known && !now.contains_key(name);
                assert_eq!(there.contains_key(name), !is_gone, "{what}: {name}");
                assert!(!is_known || there.get(name) == now.get(name), "{what}: {name} could be read");
            }
            // what lies elsewhere is as it is now
            assert!(
                now.iter().all(|(name, data)| name.starts_with(&format!("{folder}/")) || there[name] == *data),
                "{what}"
            );
            // once more, and everything is known
            let r = good(snapshot(&archive, &input, &o, NO_PROGRESS, &never()), &what);
            assert!(r.stale.is_none() && r.skipped.is_empty(), "{what}: {:?}", r.skipped);
            same_files(&contents(3), &now, &what);
            good(drop_versions(&archive, &[1, 2], &o), &what);
            same_files(&contents(3), &now, &what);
        }
    }
}

/// Somebody leaves out a folder by its name, but at that moment nobody can look where it lies. The last good copy of everything else stays, and that folder goes.
#[test]
fn left_out_of_a_missing_folder() {
    let _alone = alone();
    let (s, exclude) = (Scratch::new("missing-omitted"), vec!["omitted".to_string(), "*.tmp".into()]);
    let options = CreateOptions { exclude, ..at_level(Level::Fast) };
    // one that is called like that itself, but in the archive only
    let inputs = [input(s.join("in"), ""), input(s.join("other"), "back/omitted")];
    for name in
        ["in/a", "in/omitted/b", "in/sub/omitted/deep/c", "in/sub/d.tmp", "in/sub/e", "other/f", "other/x/omitted/g"]
    {
        save(s.join(name), name);
    }
    let archive = s.join("a.furl");
    good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "all of it");
    for x in ["in", "other"] {
        fs::rename(s.join(x), s.join(format!("{x} is away"))).unwrap();
    }
    for round in 0..2 {
        let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), "nothing is there");
        assert_eq!((r.stale, r.skipped.len()), (Some(s.join("in")), 2), "{round}");
        let a = good(open_with(&archive, ""), "open");
        let names: Vec<_> = a.entries().iter().map(|e| &e.path[..]).collect();
        let want = ["back/omitted", "back/omitted/f", "back/omitted/x", "in", "in/a", "in/sub", "in/sub/e"];
        assert_eq!(names, want, "{round}");
    }
}
/// The same with what is there, but cannot be read: a file that somebody has open, or the rest of a folder whose listing breaks off.
#[test]
fn another_way_to_what_nobody_can_read() {
    let _alone = alone();
    for (broken, copy) in [(false, false), (true, false), (false, true), (true, true)] {
        let s = Scratch::new("other-way");
        ["in/own", "shared/a", "shared/file", "shared/more/deep"].iter().for_each(|name| save(s.join(name), name));
        ["first", "second"].iter().for_each(|name| fs::create_dir(s.join(name)).unwrap());
        if HAS_LINKS || !link_to(&s.join("first"), &s.join("in/m")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        ["first/x", "second/x"].iter().for_each(|link| assert!(link_to(&s.join("shared"), &s.join(link))));
        let archive = s.join("a.furl");
        let shot = |what: &str, breaks_off: bool| {
            let inputs = [s.join("in").into()];
            let listing = breaks_off.then(|| BrokenListing::at("file"));
            let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
            drop(listing);
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
            (r.stale.is_some(), files_in(&to))
        };
        assert_eq!(shot("one way", false).1.len(), 4);
        assert!(link_to(&s.join("second"), &s.join("in/a")));
        if copy {
            save(s.join("in/copy"), "shared/file"); // this must not get the place of the old one: it is gone the next time
        }
        let lock = if broken { None } else { keep_away_from(&s.join("shared/file")) };
        for round in 0..2 {
            let what = format!("another way, broken {broken}, copy {copy}, round {round}");
            let (stale, there) = shot(&what, broken);
            let all: BTreeSet<&[u8]> = there.values().map(|x| &x[..]).collect();
            for name in ["in/own", "shared/a", "shared/file", "shared/more/deep"] {
                assert!(all.contains(name.as_bytes()), "{what}: the last copy of {name} is gone, stale: {stale}");
            }
            assert!(stale, "{what}: versions could go now");
            assert_eq!(there.get("in/m/x/file").map(|x| &x[..]), Some(&b"shared/file"[..]), "{what}");
            assert_eq!(there.contains_key("in/copy"), copy && round == 0, "{what}");
            let _ = fs::remove_file(s.join("in/copy"));
        }
        drop(lock);
        let (stale, there) = shot("all of it can be read", false);
        assert!(
            !stale && there.keys().eq(["in/a/x/a", "in/a/x/file", "in/a/x/more/deep", "in/own"]),
            "{:?}",
            there.keys()
        );
    }
}
/// Furl reads a file that looks as before once more if its date is less than two seconds before the last version, as it could have changed since without another date. A test must not depend on how long that takes
/// on this PC: with a date to come a file is always read, and with an old one never, unless there is another reason.
fn date(path: &Path, is_old: bool) {
    let hour = Duration::from_secs(3600);
    let time = if is_old { SystemTime::now() - hour } else { SystemTime::now() + hour };
    fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
}
/// Folders of the same name come together in an archive, and files that want the same name get numbers there. If one of the folders or files is out of reach, others get its name. Its last good copy stays all the
/// same, next to theirs, for as long as that lasts.
#[test]
fn several_inputs_of_one_name() {
    let _alone = alone();
    let all = ["A/jobs/sub/task", "B/jobs/sub/task", "C/jobs/sub/task"];
    let [a, b, c] = all;
    /// What is out of reach.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Out {
        /// The folder of this file, or everything of that input.
        Folder,
        Input,
        File,
    }
    fn write<'a>(s: &Scratch, there: &mut BTreeMap<&'a str, String>, name: &'a str, what: &str) {
        let text = format!("{}: {what}", &name[..1]);
        save(s.join(name), &text);
        there.insert(name, text);
    }
    // what is there in the beginning, what comes, goes and changes then, and the file that is out of reach
    type Case<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a [&'a str], &'a [&'a str], &'a str, Out);
    let cases: [Case; 13] = [
        ("another one comes", &[a], &[b], &[], &[], a, Out::Folder),
        ("two from the beginning", &[a, b], &[], &[], &[], a, Out::Folder),
        ("two, and one changes", &[a, b], &[], &[], &[b], a, Out::Folder),
        ("the second one of two", &[a, b], &[], &[], &[a], b, Out::Folder),
        ("a whole input, another one comes", &[a], &[b], &[], &[], a, Out::Input),
        ("a whole input of three", &[a, b, c], &[], &[], &[c], a, Out::Input),
        ("the second input of two", &[a, b], &[], &[], &[a], b, Out::Input),
        ("a file, and another one comes", &[b], &[a], &[], &[], b, Out::File),
        ("a file, and another one goes", &[a, b], &[], &[a], &[], b, Out::File),
        ("a file that has changed, and another one goes", &[a, b], &[], &[a], &[b], b, Out::File),
        ("a file of three", &[a, b, c], &[], &[a], &[], c, Out::File),
        ("a file that has changed, of three", &[a, b, c], &[], &[a], &[b, c], c, Out::File),
        ("a file, and all is as it was", &[a, b], &[], &[], &[a], b, Out::File),
    ];
    for (what, old, comes, goes, changes, out, how) in cases {
        for read_all in [false, true] {
            let what = format!("{what}, read all: {read_all}");
            let s = Scratch::new("one-name");
            let mut there: BTreeMap<&str, String> = BTreeMap::new();
            for x in all {
                let input = &x[..1];
                save(s.join(input).join("jobs/own"), format!("only in {input}"));
                save(s.join(input).join("jobs/sub").join(format!("0-{input}")), "the first one");
            }
            old.iter().for_each(|x| write(&s, &mut there, x, "old"));
            date(&s.join(out), false);
            let archive = s.join("a.furl");
            let inputs: [Input; 3] = ["A/jobs", "B/jobs", "C/jobs"].map(|x| s.join(x).into());
            let options = CreateOptions { read_all, ..at_level(Level::Fast) };
            let shot = |what: &str, breaks_off: bool| {
                let listing = breaks_off.then(|| BrokenListing::at(&format!("0-{}", &out[..1])));
                let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), what);
                drop(listing);
                let to = s.fresh();
                good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
                let names = files_in(&to).into_iter().filter(|(name, _)| name.contains("/sub/task"));
                (r.stale, names.map(|(name, x)| (name, String::from_utf8(x).unwrap())).collect::<BTreeMap<_, _>>())
            };
            let values = |x: &BTreeMap<String, String>| x.values().cloned().collect::<Vec<_>>();
            let (stale, first) = shot(&what, false);
            assert!(stale.is_none() && first.len() == old.len(), "{what}: {first:?}");

            let last_good = format!("{}: old", &out[..1]);
            comes.iter().for_each(|x| write(&s, &mut there, x, "new"));
            changes.iter().for_each(|x| write(&s, &mut there, x, "changed"));
            for x in goes {
                fs::remove_file(s.join(x)).unwrap();
                there.remove(x);
            }
            let (folder, away) = (s.join(&out[..1]), s.join("away"));
            let lock = if how == Out::File { keep_away_from(&s.join(out)) } else { None };
            if how == Out::File && lock.is_none() {
                return println!("Nobody can be kept away from files here");
            }
            if how == Out::Input {
                fs::rename(&folder, &away).unwrap();
            }
            // a copy that is only there for a while must not take the place of the last good one
            let copy = s.join(if out == a { "B/jobs/copy" } else { "A/jobs/copy" });
            save(&copy, &last_good);
            for round in 0..3 {
                let what = format!("{what}, round {round}");
                let (stale, now) = shot(&what, how == Out::Folder);
                let mut want: Vec<&String> = there.iter().filter(|(x, _)| **x != out).map(|(_, text)| text).collect();
                want.push(&last_good);
                for text in want {
                    assert!(now.values().any(|x| x == text), "{what}: {text} is missing in {now:?}");
                }
                assert!(stale.is_some(), "{what}: versions could go now");
                if how == Out::Input {
                    assert_eq!(stale, Some(folder.join("jobs")), "{what}: this is what is missing");
                }
                assert!(now.len() <= 2 * all.len(), "{what}: it becomes more each time: {now:?}");
                let _ = fs::remove_file(&copy);
                // something goes on in another one
                if let Some(x) = [a, b, c].into_iter().find(|x| round == 1 && *x != out && there.contains_key(x)) {
                    write(&s, &mut there, x, "later");
                }
            }
            drop(lock);
            if how == Out::Input {
                fs::rename(&away, &folder).unwrap();
            }
            let (stale, now) = shot(&what, false);
            assert_eq!((stale, values(&now)), (None, there.values().cloned().collect()), "{what}: all of it is back");
        }
    }
}
/// The same with single files: the second one is called "item (2).txt" in the archive, and that lies below the name of no input. One of them is locked, or its folder is away, whichever stands first, and whatever else has that name.
#[test]
fn several_files_of_one_name() {
    let _alone = alone();
    let cases: [(&str, &[&str], &str); 9] = [
        ("the second one", &["A/item.txt", "B/item.txt"], "B/item.txt"),
        ("the first one", &["A/item.txt", "B/item.txt"], "A/item.txt"),
        ("the other way round", &["B/item.txt", "A/item.txt"], "A/item.txt"),
        ("the second of three", &["A/item.txt", "B/item.txt", "C/item.txt"], "B/item.txt"),
        ("the last of three", &["A/item.txt", "B/item.txt", "C/item.txt"], "C/item.txt"),
        ("one is really called like that", &["A/item.txt", "B/item.txt", "C/item (2).txt"], "B/item.txt"),
        ("and that is it", &["A/item.txt", "B/item.txt", "C/item (2).txt"], "C/item (2).txt"),
        ("a folder has the name as well", &["A/item.txt", "D/item.txt"], "A/item.txt"),
        ("without an ending", &["A/item", "B/item"], "B/item"),
    ];
    for (what, all, out) in cases {
        for (is_away, changes, read_all, is_old) in [
            (false, true, false, false),
            (false, false, false, false),
            (true, true, false, false),
            (true, false, false, false),
            (false, false, true, false),
            (false, true, false, true),
            (false, false, false, true),
        ] {
            let what =
                format!("{what}, away: {is_away}, others change: {changes}, read all: {read_all}, old: {is_old}");
            let (s, options) = (Scratch::new("files"), CreateOptions { read_all, ..at_level(Level::Fast) });
            let path = |x: &str| s.join(if x.starts_with('D') { format!("{x}/inside") } else { x.into() });
            let mut there: BTreeMap<&str, String> = all.iter().map(|&x| (x, format!("{x}: old"))).collect();
            there.iter().for_each(|(x, text)| save(path(x), text));
            date(&path(out), is_old);
            let (archive, inputs) = (s.join("a.furl"), all.iter().map(|x| Input::from(s.join(x))).collect::<Vec<_>>());
            let shot = || {
                let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), &what);
                let to = s.fresh();
                good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), &what);
                (r.stale, files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect::<Vec<_>>())
            };
            assert_eq!(shot().0, None, "{what}");
            let (folder, away) = (s.join(&out[..1]), s.join("away"));
            let lock = if is_away { None } else { keep_away_from(&path(out)) };
            if is_away {
                fs::rename(&folder, &away).unwrap();
            } else if lock.is_none() {
                return println!("Nobody can be kept away from files here");
            }
            for round in 0..4 {
                if changes || round == 2 {
                    for (x, text) in there.iter_mut().filter(|(x, _)| **x != out) {
                        *text = format!("{x}: {round}");
                        save(path(x), text);
                    }
                }
                let (stale, now) = shot();
                // nothing is lost if one that nobody can read is known by its old date: the newest version has it as well
                let is_known = is_old && stale.is_none();
                assert!(
                    is_known || stale == Some(s.join(out)),
                    "{what}, round {round}: versions could go now, {stale:?}"
                );
                for text in there.values() {
                    assert!(now.contains(text), "{what}, round {round}: \"{text}\" is missing in {now:?}");
                }
                assert!(now.len() <= 4 * all.len(), "{what}: it becomes more each time: {now:?}");
            }
            drop(lock);
            if is_away {
                fs::rename(&away, &folder).unwrap();
            }
            let (stale, mut now) = shot();
            now.sort();
            let mut want: Vec<String> = there.into_values().collect();
            want.sort();
            assert_eq!((stale, now), (None, want), "{what}: all of it is back");
        }
    }
}
/// The same with inputs in another order, and with one that could not be read while the names were given.
#[test]
fn the_same_size_and_date_among_others() {
    let _alone = alone();
    let s = Scratch::new("dates-among");
    let write = |name: &str, text: &str, date: u64| {
        save(s.join(name), text);
        let date = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(date);
        fs::File::options().write(true).open(s.join(name)).unwrap().set_modified(date).unwrap();
    };
    let shot = |archive: &str, inputs: [&str; 2]| {
        let inputs = inputs.map(|x| Input::from(s.join(x)));
        good(snapshot(&s.join(archive), &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "a version");
        let to = s.fresh();
        good(open_with(s.join(archive), "").and_then(|a| a.extract_all(&to)), "extract");
        files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect::<BTreeSet<_>>()
    };
    let these = |all: &[&str]| all.iter().map(|x| x.to_string()).collect::<BTreeSet<_>>();
    // Both names are there as before, but now two files look like the first one.
    write("A/item", "alpha", 1_600_000_000);
    write("B/item", "bravo and more", 1_500_000_000);
    assert_eq!(shot("1.furl", ["A/item", "B/item"]), these(&["alpha", "bravo and more"]));
    write("B/item", "bravo", 1_600_000_000);
    assert_eq!(shot("1.furl", ["B/item", "A/item"]), these(&["alpha", "bravo"]));

    // One comes that looks like the one that was there. That one has changed, and is the second one now.
    fs::create_dir_all(s.join("E/jobs")).unwrap();
    write("F/jobs/item", "foxtr", 1_600_000_000);
    assert_eq!(shot("3.furl", ["E/jobs", "F/jobs"]), these(&["foxtr"]));
    write("E/jobs/item", "echo!", 1_600_000_000);
    write("F/jobs/item", "foxtrot and more", 1_500_000_000);
    assert_eq!(shot("3.furl", ["E/jobs", "F/jobs"]), these(&["echo!", "foxtrot and more"]));

    // The one between them goes, so the last one gets another number, and looks like the one that had it.
    for (x, text, date) in [("G/jobs/n", "golf 1", 1), ("G/jobs/n (2)", "golf 2", 2), ("H/jobs/n", "hotel, long", 3)] {
        write(x, text, 1_500_000_000 + date);
    }
    assert_eq!(shot("4.furl", ["G/jobs", "H/jobs"]), these(&["golf 1", "golf 2", "hotel, long"]));
    fs::remove_file(s.join("G/jobs/n (2)")).unwrap();
    write("H/jobs/n", "hotel!", 1_500_000_002);
    assert_eq!(shot("4.furl", ["G/jobs", "H/jobs"]), these(&["golf 1", "hotel!"]));

    // One is locked that has never been in the archive, and gets the name that another one had. So the copy of that one stays under this name, as it may be its own.
    write("C/jobs/a", "alpha", 1_600_000_000);
    write("D/jobs/a", "delta and more", 1_500_000_000);
    assert_eq!(shot("2.furl", ["D/jobs", "C/jobs"]), these(&["alpha", "delta and more"]));
    write("D/jobs/a (2)", "delta", 1_600_000_000);
    let Some(lock) = keep_away_from(&s.join("D/jobs/a (2)")) else {
        return println!("Nobody can be kept away from files here");
    };
    assert!(shot("2.furl", ["D/jobs", "C/jobs"]).is_superset(&these(&["alpha", "delta and more"])));
    drop(lock);
    assert_eq!(shot("2.furl", ["D/jobs", "C/jobs"]), these(&["alpha", "delta", "delta and more"]));
}
/// The same with contents that have the same checksum as well, see `lookalikes()`.
#[test]
fn the_same_size_date_and_checksum_among_others() {
    let _alone = alone();
    let s = Scratch::new("checksums-among");
    let write = |name: &str, data: &[u8], date: u64| {
        save(s.join(name), data);
        let date = SystemTime::UNIX_EPOCH + Duration::from_secs(date);
        fs::File::options().write(true).open(s.join(name)).unwrap().set_modified(date).unwrap();
    };
    let shot = |archive: &str, inputs: &[&str]| {
        let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(s.join(x))).collect();
        let r = snapshot(&s.join(archive), &inputs, &at_level(Level::Fast), NO_PROGRESS, &never());
        let stale = good(r, archive).stale.is_some();
        let to = s.fresh();
        good(open_with(s.join(archive), "").and_then(|a| a.extract_all(&to)), archive);
        (files_in(&to), stale)
    };
    for (i, x) in lookalikes(&mut Content::new("checksums-among")).iter().enumerate() {
        let archive = |k: usize| format!("{i} {k}.furl");
        let is = |(files, stale): (Files, bool), all: &[(&str, &[u8])], away: bool, what: &str| {
            same_files(&files, &furl_tests::files(all.iter().copied()), &format!("{}, {what}", x.name));
            assert_eq!(stale, away, "{}, {what}", x.name);
        };
        let (first, second) = (&x.first[..], &x.second[..]);
        let both: [(&str, &[u8]); 2] = [("item", first), ("item (2)", second)];
        let jobs: [(&str, &[u8]); 2] = [("jobs/item", first), ("jobs/item (2)", second)];
        // the inputs come in another order, and then one of them is gone
        ["A", "B"].iter().for_each(|folder| fs::create_dir_all(s.join(folder).join("jobs")).unwrap());
        write("A/jobs/item", first, 1_600_000_000);
        write("B/jobs/item", second, 1_600_000_000);
        is(shot(&archive(1), &["A/jobs", "B/jobs"]), &jobs, false, "both");
        is(shot(&archive(1), &["A/jobs", "B/jobs"]), &jobs, false, "both once more");
        let other_way = [("jobs/item", second), ("jobs/item (2)", first)];
        is(shot(&archive(1), &["B/jobs", "A/jobs"]), &other_way, false, "turned round");
        is(shot(&archive(2), &["A/jobs", "B/jobs"]), &jobs, false, "both");
        fs::remove_file(s.join("A/jobs/item")).unwrap();
        is(shot(&archive(2), &["A/jobs", "B/jobs"]), &other_way[..1], false, "one is gone");

        // One is out of reach, and the other one gets its name. So the last copy of the first one stays beside it.
        write("A/jobs/item", first, 1_500_000_000);
        is(shot(&archive(3), &["A/jobs/item", "B/jobs/item"]), &both, false, "both");
        fs::rename(s.join("A"), s.join("away")).unwrap();
        for _ in 0..2 {
            let (files, stale) = shot(&archive(3), &["A/jobs/item", "B/jobs/item"]);
            let mut now: Vec<&[u8]> = files.values().map(|x| &x[..]).collect();
            now.sort_unstable();
            let mut expected = [first, second];
            expected.sort_unstable();
            assert!(stale && now == expected, "{}: {:?}", x.name, files.keys());
        }
        fs::rename(s.join("away"), s.join("A")).unwrap();
        // but if the other one has just the same contents, one of them is enough
        write("B/jobs/item", first, 1_550_000_000);
        is(shot(&archive(4), &["A/jobs/item", "B/jobs/item"]), &[both[0], ("item (2)", first)], false, "twins");
        fs::rename(s.join("A"), s.join("away")).unwrap();
        for _ in 0..2 {
            is(shot(&archive(4), &["A/jobs/item", "B/jobs/item"]), &both[..1], true, "one of the twins is away");
        }
        fs::rename(s.join("away"), s.join("A")).unwrap();
    }
}
/// What becomes of the last copy of a file that is an input itself and shares its name with others, if these come and go meanwhile.
#[test]
fn the_last_copy_among_others() {
    let _alone = alone();
    let s = Scratch::new("among");
    let shot = |archive: &str, inputs: &[&str]| {
        let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(s.join(x))).collect();
        let archive = s.join(archive);
        let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "a version");
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        let mut now: Vec<_> = files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect();
        now.sort();
        (r.stale.is_some(), now)
    };
    // They come so quickly one after the other that they can get the same date. With one to come all of them are read.
    let write = |x: &str, text: &str| {
        save(s.join(x), text);
        date(&s.join(x), false);
    };
    ["A", "B", "C", "D"].iter().for_each(|x| write(&format!("{x}/item.txt"), x));
    write("E/item (2).txt", "E");
    let (a, b, d, e) = ("A/item.txt", "B/item.txt", "D/item.txt", "E/item (2).txt");

    // the other one gets its name, and is not there twice
    assert_eq!(shot("1.furl", &[a, b]), (false, vec!["A".into(), "B".into()]));
    fs::rename(s.join("A"), s.join("away")).unwrap();
    for _ in 0..3 {
        assert_eq!(shot("1.furl", &[a, b]), (true, vec!["A".into(), "B".into()]));
    }
    fs::rename(s.join("away"), s.join("A")).unwrap();

    // its copy has got a number, and then another file comes that gets this one
    assert_eq!(shot("2.furl", &[a, b, e]).1, ["A", "B", "E"]);
    fs::rename(s.join("E"), s.join("away")).unwrap();
    assert_eq!(shot("2.furl", &[a, b, e]), (true, vec!["A".into(), "B".into(), "E".into()]));
    for _ in 0..2 {
        assert_eq!(shot("2.furl", &[a, b, d, e]), (true, ["A", "B", "D", "E"].map(String::from).into()));
    }
    fs::rename(s.join("away"), s.join("E")).unwrap();
    assert_eq!(shot("2.furl", &[a, b, d, e]), (false, ["A", "B", "D", "E"].map(String::from).into()));

    // The version before has nothing of it, but the one before that does. So no version may go.
    assert_eq!(shot("3.furl", &[a, b]), (false, vec!["A".into(), "B".into()]));
    assert_eq!(shot("3.furl", &[a]), (false, vec!["A".into()]));
    let Some(lock) = keep_away_from(&s.join(b)) else { return println!("Nobody can be kept away from files here") };
    assert_eq!(shot("3.furl", &[a, b]), (true, vec!["A".into()]));
    // but one that has never been in there is no reason to keep them
    assert_eq!(shot("4.furl", &[a]), (false, vec!["A".into()]));
    assert_eq!(shot("4.furl", &[a, b]), (false, vec!["A".into()]));
    drop(lock);
}
/// Two folders of the same name are given, and nobody can look into one that both of them have. Its date was still that of the first one. So the files of the other one were taken for those that the version before had from the first one,
/// if they had the same size and date.
#[test]
fn a_closed_folder_beside_an_open_one_of_the_same_name() {
    let _alone = alone();
    // both can also have the same date, as folders that were unpacked together
    for later in [20_000_000, 0] {
        let s = Scratch::new("closed-beside-open");
        let (archive, first, second) = (s.join("a.furl"), s.join("first").join("jobs"), s.join("second").join("jobs"));
        for (folder, text, date) in [(&first, "of the 1st", YEAR_2020), (&second, "of the 2nd", YEAR_2020 + later)] {
            save(folder.join("sub/item"), text);
            io::set_folder_times(&folder.join("sub/item"), YEAR_2020).unwrap();
            if *folder == first {
                save(folder.join("sub/closed"), "");
            }
            io::set_folder_times(&folder.join("sub"), date).unwrap();
            io::set_folder_times(folder, date).unwrap();
        }
        let shot = |inputs: &[&PathBuf], is_closed: bool| {
            a_moment_later();
            let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
            let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(x.to_path_buf())).collect();
            let closed = is_closed.then(|| BrokenListing::at("closed"));
            good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), "a version");
            drop(closed);
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
            let mut texts: Vec<_> = files_in(&to).into_values().filter(|x| !x.is_empty()).collect();
            texts.sort_unstable();
            texts.dedup(); // if nobody can tell whose file it was, another copy stays
            texts
        };
        let both = [b"of the 1st".to_vec(), b"of the 2nd".to_vec()];
        assert_eq!(shot(&[&first], false), both[..1]);
        for is_closed in [true, true, false, true, false] {
            assert_eq!(shot(&[&first, &second], is_closed), both, "closed: {is_closed}, {later} ticks later");
        }
    }
}
/// Two folders of the same name, such as those on two drives, and one of them is away for a while. What is new in the other one is read once and not for every version, and what changes in the one that is away is
/// noticed when it is back, also if somebody has added something to the archive since.
#[test]
fn one_of_two_folders_with_the_same_name_is_away() {
    let _alone = alone();
    for gone in ["first", "second"] {
        for adds in [false, true] {
            let what = format!("the {gone} one is away, added: {adds}");
            let s = Scratch::new("one-of-two-away");
            let write = |name: &str, text: &str| {
                save(s.join(name), text);
                io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
            };
            let other = if gone == "first" { "second" } else { "first" };
            write("first/jobs/item", "alpha");
            write("second/jobs/item", "alpha");
            write(&format!("{gone}/jobs/only here"), "here");
            write("extra", "extra");
            let (archive, there, away) = (s.join("a.furl"), s.join(gone).join("jobs"), s.join(gone).join("away"));
            let shot = || {
                // both folders have the same date, as those that were unpacked together
                for folder in [&there, &away, &s.join(other).join("jobs")].into_iter().filter(|x| x.is_dir()) {
                    io::set_folder_times(folder, YEAR_2020).unwrap();
                }
                a_moment_later();
                let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
                let inputs = ["first", "second"].map(|x| Input::from(s.join(x).join("jobs")));
                let v = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), &what).version.unwrap();
                a_moment_later();
                v.read
            };
            assert_eq!(shot(), 14, "{what}");
            fs::rename(&there, &away).unwrap();
            write(&format!("{gone}/away/item"), "bravo");
            write(&format!("{other}/jobs/new"), "something new");
            // how the two that are called the same belong together is not certain while one is away, so these are read again
            let again = 13 + 10;
            assert!(shot() <= again, "{what}");
            for _ in 0..3 {
                assert!(shot() < 13, "{what}: it has been read already");
            }
            if adds {
                let add = vec![Input::from(s.join("extra"))];
                good(change(&archive, &UpdateRequest { add, ..Default::default() }, &at_level(Level::Fast)), &what);
            }
            fs::rename(&away, &there).unwrap();
            shot();
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), &what);
            let texts: Vec<_> = files_in(&to).into_values().collect();
            for text in ["alpha", "bravo", "here", "something new"] {
                assert!(texts.iter().any(|x| x == text.as_bytes()), "{what}: {text} is missing");
            }
        }
    }
}
/// The same folder on two drives, with names that have a number themselves, as Windows gives them. Up to 1.6.1 nothing of it was read again as long as nothing changed.
#[test]
fn copies_with_numbers_in_their_names() {
    let _alone = alone();
    let s = Scratch::new("copies-with-numbers");
    let names = ["a (1)", "a (2)", "a (3)", "a (2) (1)", "b (7).txt", "b.txt", "c", "sub/d (1)"];
    // each name has its own date
    let date = |name: &str| YEAR_2020 + 20_000_000 * names.iter().position(|x| *x == name).unwrap() as u64;
    let write = |folder: &str, name: &str, text: &str| {
        let path = s.join(folder).join("jobs").join(name);
        save(&path, text);
        io::set_folder_times(&path, date(name)).unwrap();
    };
    for name in names {
        write("first", name, name);
        write("second", name, name);
    }
    let inputs = ["first", "second"].map(|x| Input::from(s.join(x).join("jobs")));
    let shot = || {
        a_moment_later();
        let r = good(snapshot(&s.join("a.furl"), &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "a version");
        let to = s.fresh();
        good(open_with(s.join("a.furl"), "").and_then(|a| a.extract_all(&to)), "extract");
        let mut texts: Vec<_> = files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect();
        texts.sort();
        (r.version.unwrap().read, texts)
    };
    let bytes = 2 * names.iter().map(|x| x.len() as u64).sum::<u64>();
    let mut all: Vec<String> = names.iter().flat_map(|x| [x.to_string(), x.to_string()]).collect();
    all.sort();
    assert_eq!(shot(), (bytes, all.clone()));
    assert_eq!(shot(), (0, all.clone()));
    // one of them changes, and looks as before
    write("second", "a (2)", "A (2)");
    let at = all.iter().position(|x| x == "a (2)").unwrap();
    all[at] = "A (2)".into();
    all.sort();
    for _ in 0..2 {
        let (read, texts) = shot();
        assert!(read < bytes / 2 && texts == all, "{read} of {bytes}, {texts:?}");
    }
}
/// Two files of the same name that are equally large and have the same date: which name each of them has in the archive depends on what the other inputs have, so by size and date alone one could pass for the other.
#[test]
fn the_same_name_size_and_date() {
    let _alone = alone();
    for (names, inputs) in [
        (["A/jobs/item.txt", "B/jobs/item.txt"], ["A/jobs", "B/jobs"]),
        (["A/item.txt", "B/item.txt"], ["A/item.txt", "B/item.txt"]),
    ] {
        let s = Scratch::new("dates");
        let write = |name: &str, text: &str| {
            save(s.join(name), text);
            let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
            fs::File::options().write(true).open(s.join(name)).unwrap().set_modified(old).unwrap();
        };
        let inputs = inputs.map(|x| Input::from(s.join(x)));
        let shot = |archive: &str, what: &str| {
            let r = good(snapshot(&s.join(archive), &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
            let to = s.fresh();
            good(open_with(s.join(archive), "").and_then(|a| a.extract_all(&to)), what);
            let mut now: Vec<_> = files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect();
            now.sort();
            (r.version.unwrap().read, now)
        };
        let [a, b] = names;
        write(a, "alpha");
        write(b, "bravo");
        assert_eq!(shot("1.furl", "both"), (10, vec!["alpha".into(), "bravo".into()]));
        fs::remove_file(s.join(a)).unwrap();
        let (_, now) = shot("1.furl", "the first one is gone");
        assert!(now.contains(&"bravo".to_string()), "{inputs:?}: the archive has {now:?}, and the disk has \"bravo\"");
        // a second one comes that looks like the first, and takes its name
        assert_eq!(shot("2.furl", "one").1, ["bravo"]);
        write(a, "alpha");
        assert_eq!(shot("2.furl", "another one").1, ["alpha", "bravo"]);
        // one that is really called like the second of two others
        let third = b.replace("item", "item (2)");
        let mut three = inputs.to_vec();
        if b == "B/item.txt" {
            three.push(Input::from(s.join(&third)));
        }
        let all = |what: &str| {
            good(snapshot(&s.join("4.furl"), &three, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
            let to = s.fresh();
            good(open_with(s.join("4.furl"), "").and_then(|a| a.extract_all(&to)), what);
            files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect::<BTreeSet<_>>()
        };
        write(&third, "other");
        fs::remove_file(s.join(&third)).unwrap();
        assert!(all("without the third one").is_superset(&["alpha", "bravo"].map(String::from).into()));
        write(&third, "other");
        assert_eq!(all("with it"), ["alpha", "bravo", "other"].map(String::from).into(), "{inputs:?}");
        fs::remove_file(s.join(&third)).unwrap();
        // the same contents in both: whichever it is, it is right, and nobody reads them again
        write(b, "alpha");
        assert_eq!(shot("3.furl", "the same twice").1, ["alpha", "alpha"]);
        assert_eq!(shot("3.furl", "once more"), (0, vec!["alpha".into(), "alpha".into()]));
    }
}
/// Nobody touches a file, but other folders are given than before, or the same ones in another order or under other names. Then a file can look like the one that had its name in the version before, as large and as old, and is
/// another one. Whatever a version of the archive or the date of a folder gives away has to be used, and nothing may be read that nobody doubts.
#[test]
fn other_folders_than_before() {
    #[derive(Clone, Copy)]
    enum Step<'a> {
        /// Saves a version of these, and keeps no other one if so.
        Save(&'a [&'a str], bool),
        /// Adds these to the latest one.
        Add(&'a [&'a str]),
        Rename(&'a str, &'a str),
        /// These folders get the same date.
        Alike(&'a [&'a str]),
        /// Somebody puts another file into that folder, and it gets the date of now.
        Touch(&'a str),
        Delete(&'a str),
    }
    use Step::*;
    let _alone = alone();
    let date = |i: u64| SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000 + i);
    let (a, b) = (["A/jobs/item.txt", "alpha"], ["B/jobs/item.txt", "bravo"]);
    let c = ["C/jobs/item.txt", "charl"];
    // `aged`: the folders have not changed for long. If something has come or gone in all of them, only the archive can say that something is wrong.
    let check_with = |times: usize, what: &str, aged: bool, files: &[[&str; 2]], steps: &[Step]| {
        let s = Scratch::new("others");
        let (archive, options) = (s.join("a.furl"), at_level(Level::Fast));
        let mut marks = Vec::new();
        for [name, text] in files {
            // two of them can have the same mark by chance, see `another_file_with_the_same_mark`
            loop {
                save(s.join(name), text.repeat(times));
                let mark = marked(&s.join(name));
                if mark.is_none() || !marks.contains(&mark) {
                    marks.push(mark);
                    break;
                }
                fs::rename(s.join(name), s.join(format!("not used {}", marks.len()))).unwrap();
            }
            fs::File::options().write(true).open(s.join(name)).unwrap().set_modified(date(0)).unwrap();
        }
        let mut folders: Vec<PathBuf> =
            files.iter().flat_map(|x| Path::new(x[0]).ancestors().skip(1)).map(|x| s.join(x)).collect();
        folders.sort();
        folders.dedup();
        for (i, folder) in folders.iter().enumerate().filter(|_| aged) {
            io::set_folder_times(folder, YEAR_2020 + 10_000_000 * i as u64).unwrap();
        }
        let mut last: &[&str] = &[];
        for (n, step) in steps.iter().enumerate() {
            if !aged && n + 1 == steps.len() {
                let there = |x: &&PathBuf| x.is_dir();
                folders.iter().filter(there).for_each(|x| io::set_folder_times(x, io::now()).unwrap());
            }
            let all = |names: &[&str]| -> Vec<Input> { names.iter().map(|x| Input::from(s.join(x))).collect() };
            match step {
                Save(inputs, only) => {
                    good(snapshot(&archive, &all(inputs), &options, NO_PROGRESS, &never()), what);
                    let there: Vec<u32> =
                        good(open_with(&archive, ""), what).info().versions.iter().map(|v| v.number).collect();
                    if *only && there.len() > 1 {
                        good(forget(&archive, &there[..there.len() - 1], &options, NO_PROGRESS, &never()), what);
                    }
                    last = inputs;
                }
                Add(inputs) => {
                    let request = UpdateRequest { add: all(inputs), ..Default::default() };
                    good(update(&archive, &request, &options, NO_PROGRESS, &never()), what);
                    last = inputs;
                }
                Rename(from, to) => fs::rename(s.join(from), s.join(to)).unwrap(),
                Alike(folders) => folders.iter().for_each(|x| io::set_folder_times(&s.join(x), YEAR_2020).unwrap()),
                Touch(folder) => save(s.join(folder).join("more"), "m"),
                Delete(file) => fs::remove_file(s.join(file)).unwrap(),
            }
        }
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
        let mut there: Vec<String> = files_in(&to).into_values().map(|x| String::from_utf8(x).unwrap()).collect();
        let own_name = |x: &str| Path::new(x).file_name().unwrap().to_owned();
        let has_twin = last.iter().any(|x| last.iter().filter(|y| own_name(x) == own_name(y)).count() > 1);
        for input in last {
            let path = s.join(input);
            let files = if path.is_file() { [(String::new(), load(&path))].into() } else { files_in(&path) };
            for (name, want) in files {
                let want = String::from_utf8(want).unwrap();
                let place = there.iter().position(|x| *x == want);
                let short = |x: &str| x[..x.len().min(20)].to_string();
                let place = place.unwrap_or_else(|| {
                    let there: Vec<String> = there.iter().map(|x| short(x)).collect();
                    panic!("{what}: {input}/{name} is {}, and the archive has {there:?}", short(&want))
                });
                there.remove(place);
                let own = to.join(own_name(input)).join(&name);
                let own = if name.is_empty() { to.join(own_name(input)) } else { own };
                assert!(has_twin || load(&own) == want.as_bytes(), "{what}: {name} has something else in the archive");
            }
        }
    };
    // Small files are read as soon as there is any doubt, and larger ones are not.
    let check = |what: &str, aged: bool, files: &[[&str; 2]], steps: &[Step]| {
        for times in [1, 250_000] {
            check_with(times, &format!("{what}, {times} times"), aged, files, steps);
        }
    };
    let (ab, only_a, only_b) = (["A/jobs", "B/jobs"], ["A/jobs"], ["B/jobs"]);
    let other = |name| [name, "other"];
    // the archive has had both of them
    check("one of two is left", false, &[a, b], &[Save(&ab, false), Save(&only_b, true)]);
    check("the other way round", false, &[a, b], &[Save(&["B/jobs", "A/jobs"], false), Save(&only_a, true)]);
    check("one of three", false, &[a, b, c], &[Save(&["A/jobs", "B/jobs", "C/jobs"], false), Save(&["C/jobs"], true)]);
    check(
        "another name",
        false,
        &[a, b],
        &[Save(&["B/jobs", "A/jobs"], false), Rename("B/jobs", "B/work"), Save(&["A/jobs", "B/work"], true)],
    );
    check(
        "one that is called (2), before",
        false,
        &[a, other("A/jobs/item (2).txt"), b],
        &[Save(&ab, false), Save(&only_b, true)],
    );
    check(
        "one that is called (2), behind",
        false,
        &[a, b, other("B/jobs/item (2).txt")],
        &[Save(&ab, false), Save(&only_b, true)],
    );
    check(
        "both have a (2)",
        false,
        &[a, other("A/jobs/item (2).txt"), b, ["B/jobs/item (2).txt", "third"]],
        &[Save(&ab, false), Save(&only_b, true)],
    );
    check(
        "files are given",
        false,
        &[["A/item", "alpha"], ["B/item", "bravo"]],
        &[Save(&["A/item", "B/item"], false), Save(&["B/item"], true)],
    );
    check(
        "deep inside",
        false,
        &[["A/jobs/x/y/item", "alpha"], ["B/jobs/x/y/item", "bravo"]],
        &[Save(&ab, false), Save(&only_b, true)],
    );
    // only an older version has had both
    check("in turn", false, &[a, b], &[Save(&ab, false), Save(&only_a, false), Save(&only_b, true)]);
    check(
        "something else in between",
        false,
        &[a, b, other("D/x")],
        &[Save(&ab, false), Save(&["D"], false), Save(&only_b, true)],
    );
    check("in turn, and it is added", false, &[a, b], &[Save(&ab, false), Save(&only_a, false), Add(&only_b)]);
    let mut often = vec![Save(&ab, false)];
    often.extend((0..99).map(|_| Save(&only_a, false)));
    often.push(Save(&only_b, true));
    check("a hundred versions later", false, &[a, b], &often);
    // no version has had both, but the folder is another one
    check("instead of the first", true, &[a, b], &[Save(&only_a, false), Save(&only_b, true)]);
    check("added to the first", true, &[a, b], &[Save(&only_a, false), Add(&only_b)]);
    check(
        "deep inside the other",
        true,
        &[["A/jobs/x/item", "alpha"], ["B/jobs/x/item", "bravo"]],
        &[Save(&only_a, false), Save(&only_b, true)],
    );
    let two = [a, ["A/work/item.txt", "bravo"]];
    check(
        "they change names",
        true,
        &two,
        &[
            Save(&["A/jobs", "A/work"], false),
            Rename("A/jobs", "A/x"),
            Rename("A/work", "A/jobs"),
            Rename("A/x", "A/work"),
            Save(&["A/jobs", "A/work"], true),
        ],
    );
    check(
        "one inside takes the place of another",
        true,
        &[["all/app/v", "1.0.0"], ["all/next/v", "1.0.1"]],
        &[Save(&["all"], false), Rename("all/app", "all/old"), Rename("all/next", "all/app"), Save(&["all"], true)],
    );
    // the folder in there has the same date in both
    let sub = [
        ["A/jobs/x/item", "alpha"],
        ["B/jobs/x/item", "bravo"],
        ["B/jobs/x/y/item", "bravo"],
        ["A/jobs/x/y/item", "alpha"],
    ];
    let steps =
        [Alike(&["A/jobs/x", "A/jobs/x/y", "B/jobs/x", "B/jobs/x/y"]), Save(&only_a, false), Save(&only_b, true)];
    check("the same date inside", true, &sub, &steps);
    // several at the same time, and others than before
    check("another first one", true, &[a, b, c], &[Save(&ab, false), Save(&["C/jobs", "B/jobs"], true)]);
    check("two instead of one", true, &[a, b, c], &[Save(&["C/jobs"], false), Save(&ab, true)]);
    // the second one has nothing like it, and the third one has changed since the first one was there
    let third = [a, other("B/jobs/x"), c, other("C/jobs/more")];
    check("a third one", false, &third, &[Save(&only_a, false), Save(&only_b, false), Save(&["C/jobs"], true)]);
    // From here on no date says anything, neither those of the files nor those of the folders. But the disk knows which file is which, and so do the versions.
    let alike = Alike(&["A/jobs", "B/jobs", "C/jobs"]);
    let all = [a, b, c];
    check("as old as the other", true, &all, &[alike, Save(&only_a, false), Save(&only_b, true)]);
    check("added, as old as the other", true, &all, &[alike, Save(&only_a, false), Add(&only_b)]);
    let steps = [alike, Save(&only_a, false), Rename("A", "gone"), Rename("B", "A"), Save(&only_a, true)];
    check("what is above it has another name", true, &all, &steps);
    check("something has come", true, &all, &[Save(&only_a, false), Touch("B/jobs"), Save(&only_b, true)]);
    let two = [["all/app/v", "1.0.0"], ["all/next/v", "1.0.1"]];
    let renamed = [Rename("all/app", "all/old"), Rename("all/next", "all/app"), Touch("all/app")];
    let steps = [&[Save(&["all"], false)][..], &renamed, &[Save(&["all"], true)]].concat();
    check("one inside, and something has come", true, &two, &steps);
    let others = ["A/jobs", "C/jobs"];
    check("another second one", true, &all, &[alike, Save(&ab, false), Save(&others, true)]);
    check("another second one, changed", true, &all, &[Save(&ab, false), Touch("C/jobs"), Save(&others, true)]);
    let steps = [alike, Save(&only_a, false), Delete("A/jobs/item.txt"), Save(&ab, true)];
    check("a second one, and the first has lost a file", true, &[a, b, c, other("A/jobs/x")], &steps);
    let files = [["A/item", "alpha"], ["B/item", "bravo"]];
    check("another file is given", true, &files, &[Save(&["A/item"], false), Save(&["B/item"], true)]);
    let deep = [["A/jobs/x/y/item", "alpha"], ["B/jobs/x/y/item", "bravo"]];
    let steps =
        [Alike(&["A/jobs", "A/jobs/x", "A/jobs/x/y", "B/jobs", "B/jobs/x", "B/jobs/x/y"]), Save(&only_a, false)];
    check("deep inside, as old as the other", true, &deep, &[&steps[..], &[Save(&only_b, true)]].concat());
    // whatever else there is in the folder changes nothing
    check(
        "and something new",
        false,
        &[a, b],
        &[Save(&ab, false), Save(&only_a, false), Touch("B/jobs"), Save(&only_b, true)],
    );
}
/// A file that may be another one than before cannot be read just now. It stays as it was, but the next version must not take that for what is on the disk, whatever has become of the older versions.
#[test]
fn in_doubt_and_out_of_reach() {
    let _alone = alone();
    let s = Scratch::new("in-doubt");
    let files =
        [("A/jobs/item", "alpha"), ("B/jobs/item", "bravo"), ("C/jobs/item", "alpha"), ("C/jobs/item (2)", "bravo")];
    for (name, text) in files {
        save(s.join(name), text);
        io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
    }
    for (i, folder) in ["A/jobs", "B/jobs", "C/jobs"].iter().enumerate() {
        io::set_folder_times(&s.join(folder), YEAR_2020 + 10_000_000 * i as u64).unwrap();
    }
    let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
    // whether versions have to stay, and what "jobs/item" and "jobs/item (2)" are
    let shot = |archive: &str, inputs: &[&str]| {
        let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(s.join(x))).collect();
        let r = good(snapshot(&s.join(archive), &inputs, &options, NO_PROGRESS, &never()), "a version");
        let a = good(open_with(s.join(archive), ""), "open");
        let find = |name| {
            let i = (0..a.entries().len()).find(|&i| a.entries()[i].path == name)?;
            assert_eq!(a.entries()[i].modified, YEAR_2020);
            Some(String::from_utf8(a.whole(i).unwrap()).unwrap())
        };
        (r.stale.is_some(), find("jobs/item"), find("jobs/item (2)"))
    };
    let is = |text: &str| Some(text.to_string());
    for (archive, before) in [("1.furl", &["A/jobs", "B/jobs"][..]), ("2.furl", &["A/jobs"])] {
        assert_eq!(shot(archive, before).1, is("alpha"));
        let Some(lock) = keep_away_from(&s.join("B/jobs/item")) else {
            return println!("Nobody can be kept away from files here");
        };
        for _ in 0..3 {
            assert_eq!(shot(archive, &["B/jobs"]), (true, is("alpha"), None), "it stays, and versions do as well");
        }
        good(drop_versions(&s.join(archive), &[1, 2, 3], &options), "forget");
        drop(lock);
        assert_eq!(shot(archive, &["B/jobs"]), (false, is("bravo"), None));
    }
    // Two that look alike, and one of them cannot be read. It still gives away that this look says nothing.
    assert_eq!(shot("3.furl", &["C/jobs"]), (false, is("alpha"), is("bravo")));
    let lock = keep_away_from(&s.join("C/jobs/item (2)")).unwrap();
    assert_eq!(shot("3.furl", &["C/jobs"]), (true, is("alpha"), is("bravo")));
    drop(lock);
    good(drop_versions(&s.join("3.furl"), &[1], &options), "forget");
    io::set_folder_times(&s.join("B/jobs"), io::now()).unwrap(); // so its date does not speak against it
    assert_eq!(shot("3.furl", &["B/jobs"]), (false, is("bravo"), None));
}
/// A file changes, keeps its size and date, and is out of reach when the next version is made, alone or with its folder. The version after that must not believe that somebody has looked at it, however long it was away, and whatever has
/// become of the older versions. But nobody reads again what has not changed, or a drive that is only there now and then would be read as a whole every time. And that so much is out of reach takes next to no room.
#[test]
fn what_changed_while_it_was_out_of_reach() {
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Away {
        Folder,
        Listing,
        File,
        /// And all the others are read, whatever their dates say.
        FileOfAll,
    }
    let _alone = alone();
    const FILES: u64 = 60;
    for away in [Away::Folder, Away::Listing, Away::File, Away::FileOfAll] {
        // for how many versions, whether something else is added meanwhile, and whether the older ones go
        for (often, adds, forgets) in
            [(1, false, false), (3, false, false), (2, true, false), (1, false, true), (2, true, true)]
        {
            let what = format!("{away:?} is away {often} times, added: {adds}, forgotten: {forgets}");
            let s = Scratch::new("out-of-reach");
            let (archive, docs, gone) = (s.join("a.furl"), s.join("docs"), s.join("gone"));
            let write = |name: &str, text: &str| {
                save(s.join(name), text);
                io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
            };
            write("note", "note");
            write("docs/deep/changes", "old");
            write("more/extra", "extra");
            (0..FILES).for_each(|i| write(&format!("docs/deep/{i}"), "same"));
            let shot = |read_all| {
                let options = CreateOptions { read_all, skip_unreadable: true, ..at_level(Level::Fast) };
                let inputs = [Input::from(docs.clone()), Input::from(s.join("note"))];
                let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), &what);
                (r.stale.is_some(), r.version.unwrap())
            };
            a_moment_later();
            assert_eq!((shot(false).1.read, shot(false).1.read), (4 + 3 + 4 * FILES, 0), "{what}");
            a_moment_later();
            write("docs/deep/changes", "new");
            a_moment_later();
            for k in 0..often {
                let is_file = matches!(away, Away::File | Away::FileOfAll);
                let lock = is_file.then(|| keep_away_from(&docs.join("deep/changes")));
                if let Some(None) = lock {
                    println!("Nobody can be kept away from files here");
                    break;
                }
                let listing = (away == Away::Listing).then(|| BrokenListing::at("changes"));
                if away == Away::Folder {
                    fs::rename(&docs, &gone).unwrap();
                }
                let (is_stale, v) = shot(away == Away::FileOfAll);
                assert!(is_stale, "{what}");
                // one note for the whole folder
                assert!(k != 0 || is_file || v.added < 50, "{what}: {v:?}");
                if away == Away::Folder {
                    fs::rename(&gone, &docs).unwrap();
                }
                drop((lock, listing));
                if adds && k == 0 {
                    // the folder comes anew with that, and says nothing any more about what lies in it
                    let add = vec![input(s.join("more"), "docs/deep")];
                    good(change(&archive, &UpdateRequest { add, ..Default::default() }, &at_level(Level::Fast)), &what);
                }
            }
            if forgets {
                let all: Vec<u32> =
                    good(open_with(&archive, ""), &what).info().versions.iter().map(|v| v.number).collect();
                good(drop_versions(&archive, &all[..all.len() - 1], &at_level(Level::Fast)), &what);
            }
            let (is_stale, v) = shot(false);
            // if nobody knows any more when they were read, all of them are
            let all = if forgets && matches!(away, Away::Folder | Away::Listing) { 4 * FILES } else { 0 };
            assert_eq!((is_stale, v.read), (false, 3 + all), "{what}");
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), &what);
            assert!(files_in(&to.join("docs")) == files_in(&docs), "{what}");
        }
    }
}
/// A folder was away for many versions, and nobody can read the list of the one before them any more. That is no reason not to make a new version: what nobody can look up is read.
#[test]
fn away_since_a_version_that_nobody_can_read() {
    let _alone = alone();
    let s = Scratch::new("away-since");
    let (archive, docs, gone) = (s.join("a.furl"), s.join("docs"), s.join("gone"));
    let write = |name: &str, text: &str| {
        save(s.join(name), text);
        io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
    };
    (0..40).for_each(|i| write(&format!("docs/{i}"), "same"));
    write("docs/changes", "old");
    write("notes/first", "first");
    let shot = || {
        let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
        let inputs = [Input::from(docs.clone()), Input::from(s.join("notes"))];
        good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), "a version").version.unwrap()
    };
    a_moment_later();
    shot();
    write("docs/changes", "new");
    a_moment_later();
    fs::rename(&docs, &gone).unwrap();
    // How many lists come before the last one with everything in it, and where the one before that lies. Most are only told as the difference to another one.
    let lists = || {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        let all = &c.book.as_ref().unwrap().versions;
        let last = (1..all.len()).rev().find(|&k| all[k].back == 0)?;
        Some((last, all[last - 1].items.at + all[last - 1].items.size / 2))
    };
    let place = loop {
        if let Some((_, place)) = lists() {
            break place;
        }
        let i = shot().number;
        assert!(i < 100, "all of them are differences");
        write(&format!("notes/{i}"), &format!("{i}").repeat(i as usize));
    };
    let mut bytes = load(&archive);
    bytes[place as usize] ^= 1;
    save(&archive, bytes);
    fs::rename(&gone, &docs).unwrap();
    assert!(shot().read >= 163, "all in that folder");
    let to = s.fresh();
    good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
    assert!(files_in(&to.join("docs")) == files_in(&docs));
}
/// A file can have a date that is older than itself: copies and unpacked files keep that of the original, and many tools give the same one to everything. So an old date does not say that the file has been there for that long.
#[test]
fn files_that_are_newer_than_their_date() {
    let _alone = alone();
    let s = Scratch::new("newer");
    let write = |name: &str, text: &str| {
        save(s.join(name), text);
        io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
    };
    let shot = |archive: &str| {
        let r = good(keep(&s.join(archive), &s.join("in"), &at_level(Level::Fast)), "a version");
        let to = s.fresh();
        good(open_with(s.join(archive), "").and_then(|a| a.extract_all(&to)), "extract");
        assert_eq!(files_in(&to), files_in(&s.join("in")));
        r.version.unwrap().read
    };
    let names = ["in/app/version", "in/app/other", "in/more"];
    let begin = |archive: &str| {
        for name in names {
            write(name, "1.2.3");
        }
        write("in/next", "1.2.4");
        assert_eq!((shot(archive), shot(archive)), (20, 0), "nothing has changed");
        a_moment_later();
    };
    begin("1.furl");
    fs::remove_file(s.join("in/app/version")).unwrap();
    write("in/app/version", "1.2.4");
    assert_eq!(shot("1.furl"), 5, "another one has its place");
    begin("2.furl");
    fs::rename(s.join("in/next"), s.join("in/more")).unwrap();
    assert_eq!(shot("2.furl"), 5, "another one has got its name");
    begin("3.furl");
    write("in/app/other", "1.2.4");
    assert_eq!(shot("3.furl"), 5, "it was written again, and has got its old date back");
    // Something else about it can have changed as well. Then it is read once.
    begin("4.furl");
    set_attributes(&s.join("in/more"), true, false);
    assert_eq!((shot("4.furl"), shot("4.furl")), (5, 0), "only its attributes");
    set_attributes(&s.join("in/more"), false, false);
    // somebody adds a file to the archive after that, and nobody looks at the disk
    begin("6.furl");
    write("in/app/other", "1.2.4");
    let request = UpdateRequest { add: vec![input(s.join("in/next"), "beside")], ..Default::default() };
    good(update(&s.join("6.furl"), &request, &at_level(Level::Fast), NO_PROGRESS, &never()), "a change");
    assert_eq!(shot("6.furl"), 5, "it has changed before that");
    // Several contents have looked the same by now. As long as nothing comes or goes beside such a file, a large one is still taken for the same. A small one is read to be sure.
    begin("5.furl");
    write("in/app/large", &"large".repeat(300_000));
    assert_eq!((shot("5.furl"), shot("5.furl")), (1_500_000, 0));
    a_moment_later();
    write("in/app/large", &"other".repeat(300_000));
    write("in/app/other", "1.2.4");
    assert_eq!((shot("5.furl"), shot("5.furl")), (1_500_005, 5), "nothing has changed since");
    a_moment_later();
    save(s.join("in/app/new"), "new");
    assert_eq!((shot("5.furl"), shot("5.furl")), (3 + 1_500_005, 3 + 5), "something has come beside it");
}
/// What nobody doubts is not read again, however many files have a number in their name.
#[test]
fn a_few_numbers_among_many_files() {
    let _alone = alone();
    let (s, date) = (Scratch::new("numbers"), SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000));
    let write = |name: &str, text: &str| {
        save(s.join(name), text);
        fs::File::options().write(true).open(s.join(name)).unwrap().set_modified(date).unwrap();
    };
    for i in 0..300 {
        write(&format!("in/a file {i}.txt"), &format!("{i:07}"));
        write(&format!("in/scan ({i}).txt"), &format!("{i:07}")); // as Windows calls them if somebody renames many at once
    }
    write("in/a file 7 (2).txt", "0000007"); // a copy
    write("in/a file 8 (2).txt", "0000008 and more");
    write("in/large", &"large".repeat(300_000));
    let shot = |read_all| {
        let options = CreateOptions { read_all, ..at_level(Level::Fast) };
        let r = snapshot(&s.join("a.furl"), &[s.join("in").into()], &options, NO_PROGRESS, &never());
        good(r, "a version").version.unwrap().read
    };
    let all = files_in(&s.join("in")).values().map(|x| x.len() as u64).sum::<u64>();
    assert_eq!((shot(false), shot(false)), (all, 0));
    // Somebody has changed two and put their dates back, and that was found. Now several contents have looked the same, but nothing has come or gone beside them. So the large one is still taken for the same file.
    write("in/large", &"other".repeat(300_000));
    write("in/a file 5.txt", "changed");
    assert_eq!((shot(true), shot(false)), (all, 7));
    // these two look alike and are not: size and date do not tell whose name is whose
    a_moment_later();
    write("in/a file 9 (2).txt", "another");
    let read = (shot(false), shot(false), shot(false));
    assert_eq!(read, (7 + 7 + 1_500_000, 14 + 7, 14 + 7), "the new one, and once those whose folder has changed");
    let to = s.fresh();
    good(open_with(s.join("a.furl"), "").and_then(|a| a.extract_all(&to)), "extract");
    assert!(files_in(&to.join("in")) == files_in(&s.join("in")));
}
/// Somebody adds a file to a version, or takes one out. Nobody looks at the disk for that, so the next version must not think that all other files were seen then.
#[test]
fn versions_that_nobody_compared_with_the_disk() {
    let _alone = alone();
    let s = Scratch::new("only-added");
    let archive = s.join("a.furl");
    for i in 0..9 {
        save(s.join(format!("in/{i}")), "alpha");
        io::set_folder_times(&s.join(format!("in/{i}")), YEAR_2020).unwrap();
    }
    save(s.join("other"), "other");
    let shot = || {
        let r = snapshot(&archive, &[s.join("in").into()], &at_level(Level::Fast), NO_PROGRESS, &never());
        good(r, "a version").version.unwrap().read
    };
    let change = |request: UpdateRequest| {
        good(update(&archive, &request, &at_level(Level::Fast), NO_PROGRESS, &never()), "a change");
    };
    assert_eq!((shot(), shot()), (45, 0));
    a_moment_later();
    // A file has come before that change, so the date of its folder is older than the last version, and it is the same folder all the same. Its own date is a little in the future: with the one of now it would depend on how fast this PC is
    // whether it counts as hardly older than the versions that follow.
    save(s.join("in/new"), "new");
    io::set_folder_times(&s.join("in/new"), io::now() + 36_000_000_000).unwrap();
    change(UpdateRequest { add: vec![s.join("other").into()], ..Default::default() });
    change(UpdateRequest { remove: vec!["other".into()], ..Default::default() });
    assert_eq!(shot(), 3, "only the new one");
    let is_there = || {
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        assert_eq!(files_in(&to.join("in")), files_in(&s.join("in")));
    };
    is_there();
    // Now only such a version is left, and a file has changed before that. Nobody knows when somebody has looked for the last time, so all of them are read, and only once.
    a_moment_later();
    save(s.join("in/3"), "bravo");
    io::set_folder_times(&s.join("in/3"), YEAR_2020).unwrap();
    a_moment_later();
    change(UpdateRequest { add: vec![s.join("other").into()], ..Default::default() });
    let there: Vec<u32> = good(open_with(&archive, ""), "open").info().versions.iter().map(|v| v.number).collect();
    good(drop_versions(&archive, &there[..there.len() - 1], &at_level(Level::Fast)), "forget");
    // after that only the one of which there have been two, and the one that is not older than its version
    assert_eq!((shot(), shot()), (45 + 3, 5 + 3));
    is_there();
    // with an old date, that one is not read any more either
    io::set_folder_times(&s.join("in/new"), YEAR_2020).unwrap();
    a_moment_later();
    assert_eq!((shot(), shot()), (5 + 3, 5));
    is_there();
}
/// Whoever adds a folder to a version again and again, and that is all there is in it, has looked at everything each time. So nothing is read again and again, not even if nobody knows what an older Furl has missed. Its archive has
/// only the second version, and "more.txt" was added to that.
#[test]
fn versions_to_which_all_files_were_added() {
    let _alone = alone();
    let s = Scratch::new("all-added");
    let archive = s.join("a.furl");
    save(&archive, load(Path::new("tests/released/1.6.1-2-added-to.furl")));
    good(drop_versions(&archive, &[1], &at_level(Level::Fast)), "forget");
    for name in ["in/a.txt", "in/b.txt", "more.txt"] {
        save(s.join(name), "12345");
        io::set_folder_times(&s.join(name), 132_223_104_000_000_000).unwrap(); // 1 January 2020, as in there
    }
    let add = |names: &[&str]| {
        let request = UpdateRequest { add: names.iter().map(|x| s.join(x).into()).collect(), ..Default::default() };
        good(update(&archive, &request, &at_level(Level::Fast), NO_PROGRESS, &never()), "add");
        let v = good(open_with(&archive, ""), "open").info().versions.last().unwrap().clone();
        (v.read, v.created % 2 == 0)
    };
    assert!(!add(&["in"]).1, "nobody has looked for the other file");
    let (read, has_looked) = add(&["in", "more.txt"]);
    assert!(read >= 10 && has_looked, "{read} bytes");
    a_moment_later();
    // what looks like something else that the archive has had is read every time
    let (read, has_looked) = add(&["in", "more.txt"]);
    assert!(read <= 10 && has_looked, "{read} bytes");
    assert!(!add(&["more.txt"]).1, "nobody has looked in the folder");
}
/// Furl up to 1.6 did not say whether it had looked at the disk for a version or only added something, and it missed files that had changed but kept their size and date. This archive is one of 1.6.1: a folder with "a.txt" and "b.txt",
/// and then a version to which only "more.txt" was added. In between, "a.txt" has changed. So what counts is when each file was read, and not when the last version was made. If the first version has gone, nobody knows that, and
/// every file is read that has changed after it got its date. The other archive has two versions of 1.7, the second one made while the folder was away, and then one of 1.6.1, which does not say any more that nobody had looked at it.
#[test]
fn what_an_older_furl_has_missed() {
    let _alone = alone();
    for (example, has_gone) in [("added-to", false), ("added-to", true), ("taken-over", false)] {
        let s = Scratch::new("missed");
        let archive = s.join("a.furl");
        save(&archive, load(Path::new(&format!("tests/released/1.6.1-2-{example}.furl"))));
        let made: Vec<u64> = good(open_with(&archive, ""), "open").info().versions.iter().map(|v| v.created).collect();
        assert!(made.iter().all(|x| x % 2 == 0), "that is how versions say today that somebody has looked");
        if has_gone {
            good(drop_versions(&archive, &[1], &at_level(Level::Fast)), "forget");
        }
        let (between, date) = (made[0] + (made[1] - made[0]) / 2, 132_223_104_000_000_000); // 1 January 2020, as in there
        let before = if has_gone { date } else { made[0] - 10_000_000 };
        for (name, text, since) in [("a.txt", "other", between), ("b.txt", "bravo", before)] {
            save(s.join("in").join(name), text);
            io::set_folder_times(&s.join("in").join(name), date).unwrap();
            if !unchanged_since(&s.join("in").join(name), since) {
                return; // only on Windows can files be made to look older
            }
        }
        let shot = || {
            let r = snapshot(&archive, &[s.join("in").into()], &at_level(Level::Fast), NO_PROGRESS, &never());
            good(r, "a version").version.unwrap().read
        };
        let what = format!("{example}, the first version has gone: {has_gone}");
        assert_eq!(
            (shot(), shot()),
            (5, 5),
            "{what}. The changed one, and after that because there have been two of it"
        );
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        assert_eq!(files_in(&to.join("in")), files_in(&s.join("in")), "{what}");
    }
}
/// Two folders with the same name, and never more than one of them is there: one drive or the other. The files of both have the same names, sizes and dates. What nobody can look at stays as it was, and what is there is never taken for it.
#[test]
fn one_of_two_folders_at_a_time() {
    let _alone = alone();
    let s = Scratch::new("one-at-a-time");
    for (name, text) in [("A", "alpha"), ("B", "bravo")] {
        for file in ["item", "deep/er/item"].map(|x| format!("{name}/jobs/{x}")) {
            save(s.join(&file), text);
            io::set_folder_times(&s.join(&file), YEAR_2020).unwrap();
        }
        for folder in ["jobs/deep/er", "jobs/deep", "jobs"] {
            io::set_folder_times(&s.join(name).join(folder), YEAR_2020).unwrap();
        }
    }
    let (archive, inputs) = (s.join("a.furl"), ["A/jobs", "B/jobs"].map(|x| Input::from(s.join(x))));
    let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
    let away = |name: &str| fs::rename(s.join(name), s.join(format!("away {name}"))).unwrap();
    let back = |name: &str| fs::rename(s.join(format!("away {name}")), s.join(name)).unwrap();
    a_moment_later();
    away("B");
    let mut read = Vec::new();
    for there in ["A", "B", "A", "B", "A", "B", "A", "B", "both"] {
        read.push(good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), there).version.unwrap().read);
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), there);
        let texts: Vec<Vec<u8>> = files_in(&to).into_values().collect();
        let count = |text: &str| texts.iter().filter(|x| **x == text.as_bytes()).count();
        // Whose the one that stays is, nobody knows. So there can be one more of them, but not more and more.
        let (alpha, bravo, round) = (count("alpha"), count("bravo"), read.len());
        println!("round {round}, {there}: {alpha} and {bravo}, {} bytes read", read[round - 1]);
        let is_right =
            if round == 1 { (alpha, bravo) == (2, 0) } else { alpha >= 2 && bravo >= 2 && alpha + bravo <= 8 };
        assert!(is_right, "only {there} is there, round {round}: {alpha} and {bravo}");
        match round {
            8 => ((), back("A")),
            9 => ((), ()),
            _ if there == "A" => (away("A"), back("B")),
            _ => (away("B"), back("A")),
        };
    }
    assert_eq!(read[..2], [10, 10], "each of them is new once");
}
/// The disk knows which file is which, whatever its folders are called and whatever date they have. So a folder that is somewhere else now is not read again, and another one in its place is, once.
#[test]
fn files_have_numbers() {
    let _alone = alone();
    let s = Scratch::new("numbers");
    let mut c = Content::new("numbers");
    let (archive, options) = (s.join("a.furl"), at_level(Level::Fast));
    for folder in ["live", "next"] {
        for i in 0..40 {
            let file = s.join(folder).join("jobs").join(format!("{}/{i}", i % 3));
            save(&file, c.make(Kind::Text, 1000));
            io::set_folder_times(&file, YEAR_2020).unwrap();
        }
    }
    let shot = |folder: &str, what: &str| {
        let inputs = [Input::from(s.join(folder).join("jobs"))];
        for x in ["jobs/0", "jobs/1", "jobs/2", "jobs"] {
            io::set_folder_times(&s.join(folder).join(x), YEAR_2020).unwrap();
        }
        a_moment_later();
        let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), what);
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
        assert!(files_in(&to.join("jobs")) == files_in(&s.join(folder).join("jobs")), "{what}: it has others");
        remove_all(&to).unwrap();
        a_moment_later();
        r.version.unwrap().read
    };
    assert_eq!(shot("live", "the first time"), 40_000);
    assert_eq!(shot("live", "nothing has changed"), 0);
    fs::rename(s.join("live"), s.join("moved")).unwrap();
    assert_eq!(shot("moved", "it is somewhere else"), 0);
    fs::rename(s.join("next"), s.join("live")).unwrap();
    assert_eq!(shot("live", "another one is in its place"), 40_000);
    // who reads everything knows them the next time as well
    let all = CreateOptions { read_all: true, ..options.clone() };
    let inputs = [Input::from(s.join("live/jobs"))];
    good(snapshot(&archive, &inputs, &all, NO_PROGRESS, &never()), "read all");
    assert_eq!(shot("moved", "back to the first one"), 40_000);
}
/// A mark has few bits, so a file of another folder can look like the very one that was there. If it lies all alone, only what is around its folder says that it is not.
#[test]
fn another_file_with_the_same_mark() {
    let _alone = alone();
    for (what, names) in [
        ("alone in its folder", ["0/item", "1/item", "2/item", "3/item", "4/item"]),
        ("one of two", ["item", "other", "x/a", "x/b", "x/c"]),
    ] {
        let s = Scratch::new("same-mark");
        // one of these looks like one of those: it takes about 60 of each until there are two like that
        let mut all: [Vec<(PathBuf, Option<u32>)>; 2] = Default::default();
        let alike = loop {
            for (side, text) in ["alpha", "bravo"].into_iter().enumerate() {
                let file = s.join(format!("{text}/{}", all[side].len()));
                save(&file, text);
                let mark = marked(&file);
                all[side].push((file, mark));
            }
            let [a, b] = &all;
            let (new_a, new_b) = (a.last().unwrap(), b.last().unwrap());
            if new_a.1.is_none() {
                return println!("this disk gives its files no lasting numbers");
            }
            let to_b = a.iter().find(|x| x.1 == new_b.1).map(|x| (x.0.clone(), new_b.0.clone()));
            if let Some(alike) =
                to_b.or_else(|| b.iter().find(|x| x.1 == new_a.1).map(|x| (new_a.0.clone(), x.0.clone())))
            {
                break alike;
            }
        };
        println!("{what}: {} files until two had the same mark", 2 * all[0].len());
        for (tree, text, chosen) in [("A", "alpha", &alike.0), ("B", "bravo", &alike.1)] {
            for name in names {
                let to = s.join(tree).join(name);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                if name == names[0] {
                    fs::rename(chosen, &to).unwrap()
                } else {
                    save(&to, text)
                }
                io::set_folder_times(&to, YEAR_2020).unwrap();
            }
        }
        let live = s.join("live");
        let (archive, options) = (s.join("a.furl"), at_level(Level::Fast));
        let shot = |when: &str| {
            for folder in names.map(|x| x.rsplit_once('/').map_or("", |x| x.0)).iter().chain([&""]) {
                io::set_folder_times(&live.join(folder), YEAR_2020).unwrap();
            }
            a_moment_later();
            let r = good(snapshot(&archive, &[Input::from(live.clone())], &options, NO_PROGRESS, &never()), when);
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), when);
            assert_eq!(files_in(&to.join("live")), files_in(&live), "{what}, {when}");
            remove_all(&to).unwrap();
            a_moment_later();
            r.version.unwrap().read
        };
        fs::rename(s.join("A"), &live).unwrap();
        assert_eq!((shot("the first"), shot("the same")), (25, 0), "{what}");
        fs::rename(&live, s.join("A")).unwrap();
        fs::rename(s.join("B"), &live).unwrap();
        assert_eq!(shot("the other one"), 25, "{what}");
        shot("which stays"); // the archive knows two contents for each name now, so files as small as these are read every time
    }
}
/// Thousands of files of another folder can look like those that the version has, every single one. If the folder may be another one, all of them are read, and only once. That goes for folders deep inside as well, whatever has a number in
/// its name elsewhere. But if one of several inputs is just away for some time, nobody reads the others again.
#[test]
fn large_folders_that_look_alike() {
    let _alone = alone();
    let s = Scratch::new("large-folders");
    let write = |name: &str, text: &str| {
        save(s.join(name), text);
        io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
    };
    let date = |folder: &str, later| io::set_folder_times(&s.join(folder), YEAR_2020 + later).unwrap();
    let options = CreateOptions { skip_unreadable: true, ..at_level(Level::Fast) };
    // the bytes that were read
    let shot = |archive: &str, inputs: &[&str]| {
        let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(s.join(x))).collect();
        good(snapshot(&s.join(archive), &inputs, &options, NO_PROGRESS, &never()), "a version").version.unwrap().read
    };
    let is_there = |archive: &str, input: &str| {
        let to = s.fresh();
        good(open_with(s.join(archive), "").and_then(|a| a.extract_all(&to)), "extract");
        let name = Path::new(input).file_name().unwrap();
        assert!(files_in(&to.join(name)) == files_in(&s.join(input)), "{archive} does not have what is in {input}");
        remove_all(&to).unwrap();
    };
    // more than what is read without asking whether that is necessary
    const MANY: u64 = 1100;
    for i in 0..MANY {
        write(&format!("B/jobs/{i}"), "bravo");
        write(&format!("C/jobs/{i}"), "charl");
        write(&format!("root/jobs/{i}"), "bravo");
        write(&format!("other/{i}"), "charl");
    }
    for name in ["A/jobs/7", "A/jobs/8", "A/jobs/of A", "root/small/a", "D/jobs/of D"] {
        write(name, "alpha");
    }
    write("root/small/a (2)", "bravo");
    for (i, folder) in ["A/jobs", "B/jobs", "C/jobs", "D/jobs", "root/small", "root/jobs", "root"].iter().enumerate() {
        date(folder, 10_000_000 * i as u64);
    }
    date("other", 80_000_000);

    // Only one of two is given now. The version has the date of the first one for that folder. After that only those are read of which there have been two.
    shot("a.furl", &["A/jobs", "B/jobs"]);
    assert_eq!(shot("a.furl", &["B/jobs"]), 5 * MANY);
    is_there("a.furl", "B/jobs");
    assert_eq!(shot("a.furl", &["B/jobs"]), 5 * 2);
    // a third one that looks like the second one, file by file
    assert_eq!(shot("a.furl", &["C/jobs"]), 5 * MANY);
    is_there("a.furl", "C/jobs");
    // the first one of several is exchanged, and none is away
    shot("b.furl", &["B/jobs", "D/jobs"]);
    assert_eq!(shot("b.furl", &["C/jobs", "D/jobs"]), 5 * MANY + 5);
    let to = s.fresh();
    good(open_with(s.join("b.furl"), "").and_then(|a| a.extract_all(&to)), "extract");
    let all: Files = files_in(&s.join("C/jobs")).into_iter().chain(files_in(&s.join("D/jobs"))).collect();
    assert!(files_in(&to.join("jobs")) == all, "b.furl does not have what is in C and D");
    // a folder in there is another one now, and somewhere else is a file with a number
    let root = 5 * MANY + 10;
    assert_eq!(shot("c.furl", &["root"]), root);
    assert_eq!(shot("c.furl", &["root"]), 10, "two that look alike, and are not");
    fs::rename(s.join("root/jobs"), s.join("gone")).unwrap();
    fs::rename(s.join("other"), s.join("root/jobs")).unwrap();
    date("root", 60_000_000); // as if nothing had happened
    assert_eq!(shot("c.furl", &["root"]), root);
    is_there("c.furl", "root");

    // The first one is away, and then the second one. Nobody has to read thousands of files for that.
    shot("d.furl", &["D/jobs", "B/jobs"]);
    for name in ["D", "B"] {
        fs::rename(s.join(name), s.join("away")).unwrap();
        assert_eq!(shot("d.furl", &["D/jobs", "B/jobs"]), 0, "{name} is away");
        fs::rename(s.join("away"), s.join(name)).unwrap();
        assert_eq!(shot("d.furl", &["D/jobs", "B/jobs"]), 0, "{name} is there again");
    }
}
/// Furl up to 1.5.6 took such files for each other. In this archive, which it has made, "jobs/item" of the second version has the contents of a file that had gone by then. Nothing in there tells, and size and date still fit. So all files
/// whose names several inputs have are read once, for the first version for which none of these inputs is out of reach, and no others. Every version says which Furl has made it and whether it vouches for its files, so nothing else that
/// is done to the archive uses that up.
#[test]
fn what_an_older_furl_has_mixed_up() {
    let _alone = alone();
    let s = Scratch::new("mixed-up");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    let o = CreateOptions { skip_unreadable: true, ..at_level(Level::Balanced) };
    let latest = || {
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        String::from_utf8(load(to.join("jobs/item"))).unwrap()
    };
    let last = || {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        let v = c.book.as_ref().unwrap().versions.last().unwrap();
        (v.by, v.proven)
    };
    // That archive is older than the files here, and whatever has come since then is read once: "other" as well, which has 5 bytes and nothing to do with this. Only on Windows files can be made to look older.
    let late = Cell::new(0);
    // the bytes that were read for another version, what the file is in there, and whether that vouches for its files
    let shot = |inputs: &[&str], what: &str| {
        let inputs: Vec<Input> = inputs.iter().map(|x| Input::from(folder.join(x))).collect();
        let r = good(snapshot(&archive, &inputs, &o, NO_PROGRESS, &never()), what);
        let (by, proven) = last();
        assert_eq!(by, VERSION_NUMBER, "{what}");
        (r.version.unwrap().read - late.take(), latest(), proven)
    };
    let all = ["A/jobs", "B/jobs", "other"];
    let begin = || {
        remove_all(&folder).ok();
        save(&archive, load("tests/released/1.5.6-2-mixed-up.furl"));
        fs::create_dir_all(folder.join("A/jobs")).unwrap();
        for (name, text) in [("B/jobs/item", "bravo"), ("other", "other")] {
            save(folder.join(name), text);
            io::set_folder_times(&folder.join(name), YEAR_2020).unwrap();
            late.set(if unchanged_since(&folder.join(name), YEAR_2020) { 0 } else { 5 });
        }
        assert_eq!((latest(), last()), ("alpha".into(), (0, false)), "that archive is in order, so this says nothing");
    };
    let (wrong, right) = ("alpha".to_string(), "bravo".to_string());
    let heals = |what: &str| {
        assert_eq!(shot(&all, what), (5, right.clone(), true), "{what}: the first one");
        // An older version still has something else for a file that looks like this one, so this one is read every time, and no other.
        assert_eq!(shot(&all, what), (5, right.clone(), true), "{what}: the second one");
        let there = good(open_with(&archive, ""), what).info().versions.iter().map(|v| v.number).collect::<Vec<_>>();
        good(drop_versions(&archive, &there[..there.len() - 1], &o), what);
        assert_eq!(shot(&all, what), (0, right.clone(), true), "{what}: that is only necessary once");
    };

    begin();
    heals("nothing else");

    begin();
    good(drop_versions(&archive, &[1], &o), "forget");
    assert_eq!(last(), (0, false));
    heals("a version has gone before");

    begin();
    save(s.join("new"), "new");
    let request = UpdateRequest { add: vec![input(s.join("new"), "new")], ..Default::default() };
    good(update(&archive, &request, &o, NO_PROGRESS, &never()), "add");
    assert_eq!((last(), latest()), ((VERSION_NUMBER, false), wrong.clone()), "nobody has read that file");
    heals("something was added before");

    // a drive that is away, whichever of them
    for name in ["A/jobs", "B/jobs"] {
        begin();
        let away = folder.join("away");
        fs::rename(folder.join(name), &away).unwrap();
        // the file itself lies in the second one, and as long as that is there the first version gives the mistake away
        let want = if name == "A/jobs" { (5, right.clone(), false) } else { (0, wrong.clone(), false) };
        for _ in 0..2 {
            assert_eq!(shot(&all, name), want, "{name} is away");
        }
        fs::rename(&away, folder.join(name)).unwrap();
        heals(name);
    }

    // With one input nobody vouches for anything, but here the first version gives it away. Without that one nobody can know.
    begin();
    assert_eq!(shot(&["B/jobs", "other"], "one input"), (5, right.clone(), false));
    heals("one input");
    begin();
    good(drop_versions(&archive, &[1], &o), "forget");
    // unless the file has come after that archive was made
    let want = if late.get() == 0 { (0, wrong, false) } else { (5, right.clone(), false) };
    assert_eq!(shot(&["B/jobs", "other"], "one input"), want);
    heals("one input, and the first version has gone");

    // a file that is always open must not cost the reading of all others every time
    begin();
    let open = folder.join("A/jobs/open");
    save(&open, "open");
    io::set_folder_times(&open, YEAR_2020).unwrap();
    if let Some(lock) = keep_away_from(&open) {
        heals("a file that is open");
        drop(lock);
        assert_eq!(shot(&all, "not any more"), (4, right, true));
    }

    // whatever this Furl has read itself is as good, also in an archive that has kept no versions so far
    fs::remove_file(&archive).unwrap();
    good(make(&archive, &[input(folder.join("B/jobs"), "jobs")], &o), "an ordinary one");
    for _ in 0..2 {
        shot(&all, "from an ordinary one");
    }
    let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
    let versions = &c.book.as_ref().unwrap().versions;
    assert!(versions.len() == 3 && versions.iter().all(|v| v.by == VERSION_NUMBER && v.proven));
}

/// One of two folders of the same name is away while the files of the other one change again and again, and then that one is away. Only so many old states stay beside the files that have the name now. If the last one
/// of what is out of reach is not among them it is in an earlier version, so all of those stay.
#[test]
fn many_changes_beside_one_that_is_away() {
    let _alone = alone();
    let s = Scratch::new("many-changes");
    ["A/jobs/task", "B/jobs/task"].iter().for_each(|x| save(s.join(x), &x[..1]));
    let (archive, inputs) = (s.join("a.furl"), ["A/jobs", "B/jobs"].map(|x| Input::from(s.join(x))));
    let shot = |what: &str| {
        let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
        let a = good(open_with(&archive, ""), what);
        let all = (0..a.entries().len()).filter(|&i| !a.entries()[i].is_folder());
        (r.stale, all.map(|i| a.whole(i).unwrap()).collect::<Vec<_>>())
    };
    assert_eq!(shot("both").0, None);
    fs::rename(s.join("A"), s.join("away")).unwrap();
    for i in 0..9 {
        save(s.join("B/jobs/task"), format!("B {i}"));
        let (stale, now) = shot("A is away");
        assert_eq!(stale, Some(s.join("A/jobs")));
        for text in ["A".to_string(), format!("B {i}")] {
            assert!(now.iter().any(|x| x == text.as_bytes()), "{text} is missing after {i} changes: {now:?}");
        }
        assert!(now.len() <= 5, "it becomes more each time: {now:?}");
    }
    fs::rename(s.join("away"), s.join("A")).unwrap();
    fs::rename(s.join("B"), s.join("away")).unwrap();
    for _ in 0..3 {
        assert_eq!(shot("B is away").0, Some(s.join("B/jobs")), "the versions before have the last state of B");
        let versions = good(open_with(&archive, ""), "open").info().versions.clone();
        let is_there = versions.iter().any(|v| {
            let a = good(open_at(&archive, v.number, ""), "an earlier one");
            (0..a.entries().len()).any(|i| !a.entries()[i].is_folder() && a.whole(i).unwrap() == b"B 8")
        });
        assert!(is_there, "the last state of B is gone");
    }
    fs::rename(s.join("away"), s.join("B")).unwrap();
    let (stale, mut now) = shot("both are back");
    now.sort();
    assert_eq!((stale, now), (None, vec![b"A".to_vec(), b"B 8".to_vec()]));
}
/// Also if it is a folder that has the name now, or a link to one.
#[test]
fn a_folder_called_like_a_file_that_is_away() {
    let _alone = alone();
    for is_link in [false, true] {
        let s = Scratch::new("folder-like-a-file");
        ["A/jobs/sub/task", "B/jobs/sub/own", "C/inner"].iter().for_each(|x| save(s.join(x), x));
        let (archive, inputs) = (s.join("a.furl"), ["A/jobs", "B/jobs"].map(|x| Input::from(s.join(x))));
        let shot = || {
            let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "a snapshot");
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
            (r.stale, files_in(&to))
        };
        assert_eq!(shot(), (None, files([("jobs/sub/own", "B/jobs/sub/own"), ("jobs/sub/task", "A/jobs/sub/task")])));
        if !is_link {
            save(s.join("B/jobs/sub/task/inner"), "C/inner");
        } else if HAS_LINKS || !link_to(&s.join("C"), &s.join("B/jobs/sub/task")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        fs::rename(s.join("A"), s.join("away")).unwrap();
        for round in 0..2 {
            let (stale, now) = shot();
            let new = [("jobs/sub/own", "B/jobs/sub/own"), ("jobs/sub/task/inner", "C/inner")];
            let want = files(new.into_iter().chain([("jobs/sub/task (2)", "A/jobs/sub/task")]));
            same_files(&now, &want, &format!("a link: {is_link}, round {round}"));
            assert_eq!(stale, Some(s.join("A/jobs")));
        }
    }
}
/// Two ways lead to the same place, and only one of them is followed. If that is the other one this time, and a drive in there is gone, the version before has its files under a name where nobody looks.
#[test]
fn links_that_lead_to_the_same_place() {
    let _alone = alone();
    let s = Scratch::new("same-place");
    ["in/own", "shared/file", "drive/letter", "drive/folder/deep"].iter().for_each(|name| save(s.join(name), name));
    ["first", "second"].iter().for_each(|name| fs::create_dir(s.join(name)).unwrap());
    if HAS_LINKS || !link_to(&s.join("first"), &s.join("in/m")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    for (link, there) in [
        ("first/x", "shared"),
        ("second/x", "shared"),
        ("shared/letter", "drive/letter"),
        ("shared/folder", "drive/folder"),
    ] {
        assert!(link_to(&s.join(there), &s.join(link)), "{link}");
    }
    let archive = s.join("a.furl");
    let shot = |what: &str| {
        let inputs = [s.join("in").into()];
        let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
        (r.stale, files_in(&to))
    };
    let below = |way: &str| {
        files([
            ("in/own".to_string(), "in/own"),
            (format!("in/{way}/x/file"), "shared/file"),
            (format!("in/{way}/x/letter"), "drive/letter"),
            (format!("in/{way}/x/folder/deep"), "drive/folder/deep"),
        ])
    };
    assert_eq!(shot("one way"), (None, below("m")));
    // another one whose name comes first
    assert!(link_to(&s.join("second"), &s.join("in/a")));
    fs::rename(s.join("drive"), s.join("unplugged")).unwrap();
    for _ in 0..2 {
        let (stale, now) = shot("another way, and the drive is gone");
        let mut want = below("m");
        want.remove("in/m/x/file");
        want.insert("in/a/x/file".into(), b"shared/file".to_vec());
        same_files(&now, &want, "the drive is gone");
        assert!(stale.is_some());
    }
    fs::rename(s.join("unplugged"), s.join("drive")).unwrap();
    assert_eq!(shot("it is back"), (None, below("a")));
}
/// What is left out by its name or because it is a link that leads outside stays out, also if it is found in another way than for the version before, leads nowhere just now, and something else cannot be read.
#[test]
fn left_out_on_another_way() {
    let _alone = alone();
    let answer = |_: &[LinkOutside], _| AboutLinks::LeaveOut;
    let ask = LinksOutside::Ask(Arc::new(answer));
    let (follow, leave_out) = (LinksOutside::Follow, LinksOutside::LeaveOut);
    // names that are left out, links, and whether what is behind the link stays when nobody finds it any more
    for (exclude, links_outside, other, stays) in [
        ("omitted", &follow, false, false),
        ("OMIT*", &follow, false, false),
        ("", &leave_out, false, false),
        ("", &follow, false, true),
        ("", &ask, false, true),
        ("", &ask, true, true),
    ] {
        let s = Scratch::new("left-out-elsewhere");
        ["in/help", "shared/good", "target/private", "else/new"].iter().for_each(|name| save(s.join(name), name));
        date(&s.join("in/help"), false);
        fs::create_dir(s.join("first")).unwrap();
        if HAS_LINKS || !link_to(&s.join("target"), &s.join("shared/omitted")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        assert!(link_to(&s.join("shared"), &s.join("first/x")) && link_to(&s.join("first"), &s.join("in/m")));
        let archive = s.join("a.furl");
        let shot = |inputs: &[&str], options: &CreateOptions| {
            let inputs: Vec<Input> = inputs.iter().map(|x| s.join(x).into()).collect();
            let r = good(snapshot(&archive, &inputs, options, NO_PROGRESS, &never()), "a snapshot");
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
            (r, files_in(&to).into_keys().collect::<Vec<_>>())
        };
        let options = at_level(Level::Fast);
        assert_eq!(shot(&["in"], &options).1, ["in/help", "in/m/x/good", "in/m/x/omitted/private"]);
        fs::rename(s.join("target"), s.join("away")).unwrap();
        if other {
            assert!(link_to(&s.join("else"), &s.join("shared/another")));
        }
        let exclude = if exclude.is_empty() { Vec::new() } else { vec![exclude.to_string()] };
        let options = CreateOptions { exclude, links_outside: links_outside.clone(), ..options };
        let lock = keep_away_from(&s.join("in/help"));
        for round in 0..2 {
            let what =
                format!("without {:?}, {links_outside:?}, another link: {other}, round {round}", options.exclude);
            let (r, now) = shot(&["in", "first", "shared"], &options);
            let is_there = now.iter().any(|x| x.ends_with("omitted/private"));
            assert_eq!(is_there, stays, "{what}: {now:?}");
            assert!(now.contains(&"in/help".into()) && r.stale.is_some(), "{what}: {now:?}");
        }
        drop(lock);
    }
}
/// Somebody says no to one link while nobody can follow another. That is no answer about the other one: what it led to is still in the new version, and the versions before have to stay.
#[test]
fn links_out_of_reach_while_somebody_is_asked() {
    let _alone = alone();
    let s = Scratch::new("out-of-reach");
    ["drive/file", "drive/folder/deep", "in/own", "else/new"].iter().for_each(|name| save(s.join(name), name));
    if HAS_LINKS || !link_to(&s.join("drive/file"), &s.join("in/to a file")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    assert!(link_to(&s.join("drive/folder"), &s.join("in/to a folder")));
    let archive = s.join("a.furl");
    let shot = |answer: AboutLinks, right: &[&str]| {
        let right: Vec<PathBuf> = right.iter().map(|name| s.join(name)).collect();
        let ask = LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], _| {
            assert!(links.iter().map(|x| &x.path).eq(&right), "{links:?}");
            answer
        }));
        let options = CreateOptions { links_outside: ask, ..at_level(Level::Fast) };
        let r = good(snapshot(&archive, &[s.join("in").into()], &options, NO_PROGRESS, &never()), "a snapshot");
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        (r.stale, r.skipped.len(), files_in(&to))
    };
    let all =
        files([("in/own", "in/own"), ("in/to a file", "drive/file"), ("in/to a folder/deep", "drive/folder/deep")]);
    let both = ["in/to a file", "in/to a folder"];
    assert_eq!(shot(AboutLinks::Follow, &both), (None, 0, all.clone()));
    // the drive is unplugged, and there is something else to ask about
    fs::rename(s.join("drive"), s.join("unplugged")).unwrap();
    assert!(link_to(&s.join("else"), &s.join("in/unrelated")));
    for answer in [AboutLinks::LeaveOut, AboutLinks::LeaveOut, AboutLinks::Follow] {
        let (stale, skipped, now) = shot(answer, &["in/unrelated"]);
        let mut want = all.clone();
        if answer == AboutLinks::Follow {
            want.insert("in/unrelated/new".into(), b"else/new".to_vec());
        }
        same_files(&now, &want, &format!("{answer:?}"));
        assert!(stale.is_some_and(|x| x == s.join(both[0])) && skipped == 2, "{answer:?}: {skipped}");
    }
    // it is there again, and now they are among those that somebody says no to
    fs::rename(s.join("unplugged"), s.join("drive")).unwrap();
    let all_three = [both[0], both[1], "in/unrelated"];
    assert_eq!(shot(AboutLinks::LeaveOut, &all_three), (None, 0, files([("in/own", "in/own")])));
}
/// Somebody says no to a link, and while they were thinking about it the drive went away that it leads to, or that it lies on itself. What is behind it was not wanted, so it does not stay as if it were only out of
/// reach.
#[test]
fn links_that_were_declined_and_are_gone() {
    let _alone = alone();
    for gone in ["far", "shared", "nothing"] {
        let s = Scratch::new("declined-and-gone");
        ["in/own", "shared/good", "far/file"].iter().for_each(|name| save(s.join(name), name));
        if HAS_LINKS || !link_to(&s.join("far"), &s.join("shared/out")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        assert!(link_to(&s.join("shared"), &s.join("in/way")));
        let (archive, inputs) = (s.join("a.furl"), ["in", "shared"].map(|x| Input::from(s.join(x))));
        let shot = |links_outside| {
            let options = CreateOptions { links_outside, ..at_level(Level::Fast) };
            let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), gone);
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), gone);
            (r, files_in(&to).into_keys().collect::<Vec<_>>())
        };
        let all = shot(LinksOutside::Follow).1;
        assert!(all.iter().any(|x| x.ends_with("out/file")), "{all:?}");
        let (from, to) = (s.join(gone), s.join("away"));
        let ask = LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], _| {
            assert!(links.len() == 1 && links[0].path.ends_with("out"), "{links:?}");
            let _ = fs::rename(&from, &to);
            AboutLinks::LeaveOut
        }));
        let (r, now) = shot(ask);
        assert_eq!(now, ["in/own", "in/way/good", "shared/good"], "{gone}");
        // what is good stays because nobody can get there, and that is all
        assert_eq!(r.stale.is_some(), gone == "shared", "{gone}: {:?}", r.stale);
        if gone != "shared" {
            let skipped: Vec<_> = r.skipped.iter().map(|x| &x.path).collect();
            assert_eq!(
                (skipped, r.links_outside.len()),
                (vec![], 1),
                "{gone}: left out as somebody wanted, and not missing"
            );
        }
    }
}
/// A drive can go away in the middle of a snapshot: while somebody is asked about a link, or later, when everything has been listed. Then its files are not deleted, but out of reach.
#[test]
fn links_and_a_drive_that_goes_meanwhile() {
    let _alone = alone();
    for (in_the_question, read_all) in [(true, true), (false, true), (true, false), (false, false)] {
        let s = Scratch::new("goes-away");
        let names = ["in/changes", "in/stays", "in/sub/goes", "far/file", "last/bell"];
        // old ones: whatever is there is taken for unchanged then, without being read
        let save_old = |name: &str| {
            save(s.join(name), name);
            io::set_folder_times(&s.join(name), YEAR_2020).unwrap();
        };
        names.iter().for_each(|name| save_old(name));
        if HAS_LINKS || !link_to(&s.join("far/file"), &s.join("in/to a file")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        // a folder that is packed itself, and once more through a link
        save_old("beside/deep");
        assert!(link_to(&s.join("beside"), &s.join("in/way")));
        let (archive, inputs) = (s.join("a.furl"), ["in", "beside", "last"].map(|x| Input::from(s.join(x))));
        good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "the first one");
        save(s.join("in/changes"), "another text");
        save(s.join("in/new"), "new");
        let (one, folder, away) = (s.join("in/sub/goes"), s.join("in"), s.join("away"));
        let ask = |what: &'static str| {
            let (one, folder, away) = (one.clone(), folder.clone(), away.clone());
            LinksOutside::Ask(Arc::new(move |_: &[LinkOutside], _| {
                let (one, folder, away) = (one.clone(), folder.clone(), away.clone());
                let happens = move || match what {
                    "a file" => fs::remove_file(&one).unwrap(),
                    "what a link leads to" => fs::rename(folder.with_file_name("beside"), &away).unwrap(),
                    _ => fs::rename(&folder, &away).unwrap(),
                };
                // whatever the answer is, everything is listed once more
                if in_the_question {
                    happens()
                } else {
                    when_listed("bell", happens)
                }
                AboutLinks::LeaveOut
            }))
        };
        let shot = |what: &'static str| {
            let options = CreateOptions { links_outside: ask(what), read_all, ..at_level(Level::Fast) };
            let r = good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), what);
            let a = good(open_with(&archive, ""), what);
            let all = a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder());
            (r.stale, r.skipped.len(), all.map(|(i, e)| (e.path.clone(), a.whole(i).unwrap())).collect::<Files>())
        };
        // how many are named that could not be read
        let told = |then: usize, later: usize| if in_the_question { then } else { later };
        let (stale, skipped, now) = shot("a drive");
        let beside = [("beside/deep", "beside/deep"), ("in/way/deep", "beside/deep"), ("last/bell", "last/bell")];
        let with = |more: &[(&str, &str)]| files(beside.iter().chain(more).copied());
        let old = [("in/changes", "in/changes"), ("in/stays", "in/stays"), ("in/sub/goes", "in/sub/goes")];
        same_files(&now, &with(&old), "a drive");
        assert!(stale.is_some_and(|x| x.starts_with(&folder)) && skipped == told(1, 5), "{skipped}");
        fs::rename(&away, &folder).unwrap();
        // the link is still there, but nothing behind it
        let new = [("in/changes", "another text"), ("in/new", "new"), ("in/stays", "in/stays")];
        let (stale, skipped, now) = shot("what a link leads to");
        same_files(&now, &with(&[&new[..], &old[2..]].concat()), "what a link leads to");
        assert!(stale.is_some() && skipped == 2, "{skipped}");
        fs::rename(&away, s.join("beside")).unwrap();
        // but a file is deleted if its folder is still there
        let (stale, skipped, now) = shot("a file");
        same_files(&now, &with(&new), "a file");
        assert_eq!((stale, skipped), (None, told(0, 1)));
    }
}

/// A file that seems to be empty is not read. If its drive goes away after the listing, nobody knows whether it is: folders can be behind.
#[test]
fn an_empty_file_on_a_drive_that_goes_meanwhile() {
    let _alone = alone();
    let s = Scratch::new("empty-gone");
    save(s.join("far/log"), "all that was in there");
    save(s.join("last/bell"), "bell");
    let (archive, inputs) = (s.join("a.furl"), ["far", "last"].map(|x| Input::from(s.join(x))));
    let shot = || good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), "a snapshot");
    shot();
    save(s.join("far/log"), "");
    let (far, away) = (s.join("far"), s.join("away"));
    when_listed("bell", move || fs::rename(&far, &away).unwrap());
    let r = shot();
    assert!(r.stale.is_some() && r.skipped.len() == 1, "{:?}, {:?}", r.stale, r.skipped);
    let to = s.fresh();
    good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
    assert_eq!(load(to.join("far/log")), b"all that was in there");
    // and when it is there again it is empty indeed
    fs::rename(s.join("away"), s.join("far")).unwrap();
    let r = shot();
    assert!(r.stale.is_none() && r.skipped.is_empty(), "{:?}, {:?}", r.stale, r.skipped);
    let to = s.fresh();
    good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
    assert_eq!(load(to.join("far/log")), b"");
}

/// The same behind a link in another place, which nobody follows this time as another one leads to the same place: what the version before has under its name is out of reach, and not deleted.
#[test]
fn two_links_and_a_drive_that_goes_meanwhile() {
    let _alone = alone();
    let s = Scratch::new("two-links-gone");
    ["in/own", "drive/file", "drive/sub/deep", "last/bell"].iter().for_each(|name| save(s.join(name), name));
    ["first", "second"].iter().for_each(|name| fs::create_dir(s.join(name)).unwrap());
    if HAS_LINKS || !link_to(&s.join("first"), &s.join("in/m")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    assert!(link_to(&s.join("drive"), &s.join("first/x")) && link_to(&s.join("drive"), &s.join("second/x")));
    let (archive, inputs) = (s.join("a.furl"), ["in", "last"].map(|x| Input::from(s.join(x))));
    let shot = |what: &str| {
        let r = good(snapshot(&archive, &inputs, &at_level(Level::Fast), NO_PROGRESS, &never()), what);
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), what);
        (r.stale.is_some(), files_in(&to))
    };
    let below = |link: &str| {
        let names = [(format!("in/{link}/x/file"), "drive/file"), (format!("in/{link}/x/sub/deep"), "drive/sub/deep")];
        let others = [("in/own".to_string(), "in/own"), ("last/bell".to_string(), "last/bell")];
        files(names.into_iter().chain(others))
    };
    assert_eq!(shot("one link"), (false, below("m")));
    assert!(link_to(&s.join("second"), &s.join("in/a")));
    let (drive, away) = (s.join("drive"), s.join("away"));
    when_listed("bell", move || fs::rename(&drive, &away).unwrap());
    for what in ["the drive goes meanwhile", "it is still away"] {
        let (stale, now) = shot(what);
        same_files(&now, &below("m"), what);
        assert!(stale, "{what}: the versions before have to stay");
    }
    fs::rename(s.join("away"), s.join("drive")).unwrap();
    assert_eq!(shot("it is back"), (false, below("a")));
}

/// Files are read from copies of their drives, all of them made at one moment. What happens to the files themselves afterwards makes no difference, and everything is called what it is called on the drives.
#[test]
fn files_from_shadow_copies() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("shadow"), Content::new("shadow"));
    let (drive, copy, archive) = (s.join("drive"), s.join("copy"), s.join("a.furl"));
    let work = drive.join("work");
    some_files(&work, &mut c, 12, 40_000);
    save(work.join("sub/changes.txt"), "as it was");
    save(work.join("sub/as long.txt"), "before");
    save(work.join("goes.txt"), "it was there");
    save(work.join("locked.pst"), c.make(Kind::Text, 90_000));
    for name in files_in(&drive).keys() {
        io::set_folder_times(&drive.join(name), YEAR_2020).unwrap();
    }
    // the moment that all of it is from
    let o = at_level(Level::Fast);
    good(pack(s.join("moment.furl"), &drive, &o).and_then(|_| open_with(s.join("moment.furl"), "")), "a copy")
        .extract_all(&copy)
        .unwrap();
    let mut want: Files = files_in(&copy.join("work"));
    // and what happens then
    save(work.join("sub/changes.txt"), "something else");
    save(work.join("sub/as long.txt"), "behind");
    save(work.join("new.txt"), "too late");
    fs::remove_file(work.join("goes.txt")).unwrap();
    let lock = keep_away_from(&work.join("locked.pst"));
    let (inputs, copies) = ([work.clone().into()], CreateOptions { shadow_copy: true, ..o.clone() });
    let shot = |o: &CreateOptions| good(snapshot(&archive, &inputs, o, NO_PROGRESS, &never()), "a version");
    let there = || {
        let to = s.fresh();
        good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
        files_in(&to.join("work"))
    };

    // Windows calls a copy something like \\?\GLOBALROOT\Device\HarddiskVolumeShadowCopy1\ and takes that as it is, up to the last character
    let (own, its_copy) = (io::usual_path(&real(&drive).unwrap()), fs::canonicalize(&copy).unwrap().join(""));
    pretend_copies(Some(vec![(own.clone(), its_copy)]));
    let r = shot(&copies);
    assert!(r.skipped.is_empty() && r.stale.is_none() && r.without_copy.is_empty(), "{:?}", r.skipped);
    same_files(&there(), &want, "from the copy");
    assert_eq!(shot(&copies).version.unwrap().read, 0, "nothing has changed there");
    // what cannot be read there is called what it is called on the drive
    if let Some(_other) = keep_away_from(&copy.join("work/sub/changes.txt")) {
        let r = shot(&CreateOptions { read_all: true, ..copies.clone() });
        assert_eq!((r.skipped.len(), &r.skipped[0].path), (1, &work.join("sub/changes.txt")));
        assert_eq!(r.kept, [work.join("sub/changes.txt")]);
        same_files(&there(), &want, "and stays");
    }
    // The whole drive. If its copy goes away, everything stays as it was the last time, and nobody hears of a folder that he does not know.
    let (whole, inputs_of_all) = (s.join("whole.furl"), [drive.clone().into()]);
    let of_all = || {
        let to = s.fresh();
        good(good(open_with(&whole, ""), "open").extract_all(&to), "extract");
        files_in(&to.join("drive/work"))
    };
    for is_there in [true, false] {
        if !is_there {
            pretend_copies(Some(vec![(own.clone(), s.join("gone"))]));
        }
        let r = good(snapshot(&whole, &inputs_of_all, &copies, NO_PROGRESS, &never()), "the whole drive");
        let why: Vec<String> = r.skipped.iter().map(|x| x.reason.to_string()).collect();
        assert_eq!(why, if is_there { vec![] } else { vec!["\"drive\" was not found."] });
        let kept = if is_there { vec![] } else { vec![drive.clone()] };
        assert_eq!((&r.kept, r.stale), (&kept, kept.first().cloned()), "there: {is_there}");
        same_files(&of_all(), &want, "the whole drive");
    }
    // without copies, everything is as it is on the drive now
    pretend_copies(None);
    let r = shot(&o);
    assert!(r.without_copy.is_empty());
    assert_eq!(r.skipped.len(), usize::from(lock.is_some()), "{:?}", r.skipped);
    want.remove("goes.txt");
    want.insert("new.txt".into(), b"too late".into());
    want.insert("sub/changes.txt".into(), b"something else".into());
    // it has the date that it had in the copy, so it does not pass for unchanged
    want.insert("sub/as long.txt".into(), b"behind".into());
    same_files(&there(), &want, "from the drive");
    // where nobody can make such copies people hear why
    if cfg!(not(windows)) {
        let e = fails(snapshot(&archive, &inputs, &copies, NO_PROGRESS, &never()), Errc::Unsupported, "on Linux");
        assert!(e.detail.contains("only make shadow copies on Windows"), "{e}");
    }
}
/// Files that people have chosen are deleted after the copy was made, or the whole folder around them: the copy still has them. What was never there is missing all the same.
#[test]
fn chosen_files_that_go_after_the_shadow_copy() {
    let _alone = alone();
    let (s, o) = (Scratch::new("shadow-goes"), CreateOptions { shadow_copy: true, ..at_level(Level::Fast) });
    let (drive, copy) = (s.join("drive"), s.join("copy"));
    for (place, text) in [(&drive, "now"), (&copy, "as it was")] {
        for name in ["work/stays.txt", "work/goes.txt", "gone/deep/x.txt", "gone/y.txt"] {
            save(place.join(name), format!("{text}: {name}"));
        }
    }
    fs::remove_file(drive.join("work/goes.txt")).unwrap();
    fs::remove_dir_all(drive.join("gone")).unwrap();
    let real = |path: &Path| io::usual_path(&real(path).unwrap());
    let inputs =
        ["work/stays.txt", "work/goes.txt", "gone/deep/x.txt", "gone", "work/never.txt", "gone/../work/goes.txt"];
    for (i, input) in inputs.into_iter().enumerate() {
        let archive = s.join(format!("{i}.furl"));
        save(s.join("other.txt"), "so that there is something");
        pretend_copies(Some(vec![(real(&drive), fs::canonicalize(&copy).unwrap().join(""))]));
        let inputs = [drive.join(input).into(), s.join("other.txt").into()];
        let r = snapshot(&archive, &inputs, &o, NO_PROGRESS, &never());
        pretend_copies(None);
        let (r, to) = (good(r, input), s.fresh());
        good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
        let mut there = files_in(&to);
        there.remove("other.txt");
        let was = |name: &str| format!("as it was: {name}").into_bytes();
        let want: Files = match input {
            "gone" => ["gone/deep/x.txt", "gone/y.txt"].map(|x| (x.to_string(), was(x))).into(),
            "work/never.txt" => Files::new(),
            // Windows makes sense of that before it looks at anything, others need the folder
            "gone/../work/goes.txt" => {
                assert!(there.values().all(|x| *x == was("work/goes.txt")), "{there:?}");
                continue;
            }
            _ => [(input.rsplit('/').next().unwrap().to_string(), was(input))].into(),
        };
        assert_eq!(r.skipped.len(), usize::from(want.is_empty()), "{input}: {:?}", r.skipped);
        same_files(&there, &want, input);
    }
}
/// A link in a copy leads to the drive itself, but what is behind it is read from the copy as well. If it leads to a drive without a copy people hear of that, although they have not named that drive.
#[cfg(windows)]
#[test]
fn links_in_shadow_copies() {
    let _alone = alone();
    let (s, o) = (Scratch::new("shadow-links"), CreateOptions { shadow_copy: true, ..at_level(Level::Fast) });
    let (drive, copy, other, archive) = (s.join("drive"), s.join("copy"), s.join("other"), s.join("a.furl"));
    save(other.join("note.txt"), "as it is now");
    for (place, text) in [(&copy, "as it was"), (&drive, "it has changed")] {
        save(place.join("work/own.txt"), text);
        save(place.join("far/deep/behind a link.txt"), text);
        for (to, link) in [(drive.join("far"), "work/link"), (other.clone(), "work/to another drive")] {
            assert!(junction_to(&to, &place.join(link)), "{link}");
        }
    }
    save(drive.join("far/deep/new.txt"), "too late");
    let real = |path: &Path| io::usual_path(&real(path).unwrap());
    pretend_copies(Some(vec![(real(&drive), fs::canonicalize(&copy).unwrap().join(""))]));
    let r = snapshot(&archive, &[drive.join("work").into()], &o, NO_PROGRESS, &never());
    pretend_copies(None);
    let (r, to) = (good(r, "a version"), s.fresh());
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    assert_eq!(r.without_copy, [real(&other).ancestors().last().unwrap()]);
    good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
    let want = files([
        ("work/own.txt", "as it was"),
        ("work/link/deep/behind a link.txt", "as it was"),
        ("work/to another drive/note.txt", "as it is now"),
    ]);
    same_files(&files_in(&to), &want, "links");
}
/// Somebody changes a link after the copy was made. What it leads to now is not from that moment, so nobody takes it for that: the link is named, and what the version before has stays.
#[cfg(windows)] // Linux makes no shadow copies, and links go into archives as links there
#[test]
fn links_that_change_after_the_shadow_copy() {
    let _alone = alone();
    let (s, o) = (Scratch::new("shadow-changed"), CreateOptions { shadow_copy: true, ..at_level(Level::Fast) });
    let (drive, copy, archive) = (s.join("drive"), s.join("copy"), s.join("a.furl"));
    let link = |to: &str, at: &Path| assert!(junction_to(&drive.join(to), at), "{at:?}");
    for place in [&drive, &copy] {
        save(place.join("work/own.txt"), "own");
        for name in ["old", "new"] {
            save(place.join(name).join("x.txt"), name);
        }
        // one that leads there at once, and one that goes by another link
        link("old", &place.join("work/link"));
        link("old", &place.join("between"));
        link("between", &place.join("work/two"));
    }
    let real = |path: &Path| io::usual_path(&real(path).unwrap());
    let shot = |archive: &Path, input: &str| {
        pretend_copies(Some(vec![(real(&drive), fs::canonicalize(&copy).unwrap().join(""))]));
        let r = snapshot(archive, &[drive.join(input).into()], &o, NO_PROGRESS, &never());
        pretend_copies(None);
        let (r, to) = (good(r, "a version"), s.fresh());
        good(good(open_with(archive, ""), "open").extract_all(&to), "extract");
        (r, files_in(&to))
    };
    let want = files([("work/own.txt", "own"), ("work/link/x.txt", "old"), ("work/two/x.txt", "old")]);
    let (r, there) = shot(&archive, "work");
    assert!(r.skipped.is_empty(), "{:?}", r.skipped);
    same_files(&there, &want, "nothing has changed");
    // Whoever names the link itself, or something behind it, gets what it led to at that moment as well. What is found there is called by the last part of that.
    let direct = [
        ("work/link", "link/x.txt"),
        ("work/link/x.txt", "x.txt"),
        ("work/two", "two/x.txt"),
        ("work/two/x.txt", "x.txt"),
    ];
    for (i, (input, name)) in direct.iter().enumerate() {
        let (r, there) = shot(&s.join(format!("{i}.furl")), input);
        assert!(r.skipped.is_empty(), "{input}: {:?}", r.skipped);
        same_files(&there, &files([(*name, "old")]), input);
    }
    for (changed, named) in [("work/link", vec!["work/link"]), ("between", vec!["work/link", "work/two"])] {
        fs::remove_dir(drive.join(changed)).or_else(|_| fs::remove_file(drive.join(changed))).unwrap();
        link("new", &drive.join(changed));
        let (r, there) = shot(&archive, "work");
        let mut skipped: Vec<_> = r.skipped.iter().map(|x| x.path.clone()).collect();
        skipped.sort();
        assert_eq!(skipped, named.iter().map(|x| drive.join(x)).collect::<Vec<_>>(), "{changed}");
        assert!(r.skipped.iter().all(|x| x.reason.detail.contains("changed during the backup")), "{:?}", r.skipped);
        assert!(r.stale.is_some(), "no earlier version may go");
        same_files(&there, &want, changed);
        for (i, (input, name)) in direct.iter().enumerate() {
            let has_changed = named.iter().any(|x| input.starts_with(x));
            let (r, there) = shot(&s.join(format!("{i}.furl")), input);
            let skipped: Vec<_> = r.skipped.iter().map(|x| x.path.clone()).collect();
            assert_eq!(skipped, if has_changed { vec![drive.join(input)] } else { vec![] }, "{changed}: {input}");
            assert_eq!(r.stale.is_some(), has_changed, "{changed}: {input}");
            same_files(&there, &files([(*name, "old")]), input);
        }
        // and without an earlier version there is nothing of it, rather than something else
        let first = s.join(format!("{}.furl", s.fresh().file_name().unwrap().display()));
        pretend_copies(Some(vec![(real(&drive), fs::canonicalize(&copy).unwrap().join(""))]));
        let r = snapshot(
            &first,
            &[drive.join("work/two/x.txt").into(), drive.join("work/own.txt").into()],
            &o,
            NO_PROGRESS,
            &never(),
        );
        pretend_copies(None);
        assert_eq!(good(r, "the first one").skipped.len(), usize::from(changed == "between"), "{changed}");
    }
}
/// Of all that could not be read people hear why, and which of it the new version has as it was the last time.
#[test]
fn what_stays_is_named() {
    let _alone = alone();
    let (s, o) = (Scratch::new("stays-named"), at_level(Level::Fast));
    let (folder, drive, archive) = (s.join("in"), s.join("drive"), s.join("a.furl"));
    for name in ["open.pst", "other.txt", "sub/a.txt", "sub/deep/b.txt"] {
        save(folder.join(name), name);
    }
    save(drive.join("sub/c.txt"), "on another drive");
    let inputs = [folder.clone().into(), drive.clone().into()];
    let shot = || good(snapshot(&archive, &inputs, &o, NO_PROGRESS, &never()), "a version");
    assert!(shot().kept.is_empty());
    save(folder.join("new.pst"), "nobody has ever read this");
    save(folder.join("open.pst"), "something else by now");
    fs::rename(&drive, s.join("away")).unwrap();
    let locks = ["open.pst", "new.pst"].map(|name| keep_away_from(&folder.join(name)));
    let r = shot();
    let sorted = |mut all: Vec<PathBuf>| {
        all.sort();
        all
    };
    let files = |names: &[&str]| names.iter().map(|name| folder.join(name)).collect::<Vec<_>>();
    let [skipped, kept] = match locks[0] {
        Some(_) => [files(&["new.pst", "open.pst"]), files(&["open.pst"])],
        None => [vec![], vec![]],
    };
    let with_drive = |all: Vec<PathBuf>| sorted([all, vec![drive.clone()]].concat());
    assert_eq!(sorted(r.skipped.into_iter().map(|x| x.path).collect()), with_drive(skipped));
    assert_eq!(sorted(r.kept), with_drive(kept));
}

/// Only what the new version really has from the one before is named as such: a drive or a folder that has never been in the archive is not, whatever else stays. Somebody could delete the only copy otherwise.
#[test]
fn what_never_was_there_is_not_named() {
    let _alone = alone();
    let (s, o) = (Scratch::new("never-named"), at_level(Level::Fast));
    let (work, other, archive) = (s.join("work"), s.join("one/jobs"), s.join("a.furl"));
    for file in [work.join("a.txt"), other.join("b.txt"), other.join("c.txt")] {
        save(file, "something");
    }
    let shot = |inputs: &[Input]| good(snapshot(&archive, inputs, &o, NO_PROGRESS, &never()), "a version");
    let known: [Input; 2] = [work.clone().into(), other.clone().into()];
    assert!(shot(&known).skipped.is_empty());
    // nobody has ever seen these: a whole drive, which has no name of its own, and another folder called "jobs"
    let (drive, jobs) = (input(s.join("drive"), "/"), input(s.join("two/jobs"), ""));
    let before = load(&archive);
    let away = |path: &Path| fs::rename(path, s.join("away")).unwrap();
    let back = |path: &Path| fs::rename(s.join("away"), path).unwrap();
    let told = |more: &Input| {
        save(&archive, &before);
        let r = shot(&[&known[..], std::slice::from_ref(more)].concat());
        (r.skipped.iter().map(|x| x.path.clone()).collect::<Vec<_>>(), r.kept)
    };
    away(&work);
    assert_eq!(told(&drive), (vec![work.clone(), drive.source.clone()], vec![work.clone()]));
    assert_eq!(told(&jobs), (vec![work.clone(), jobs.source.clone()], vec![work.clone()]));
    back(&work);
    // the one that is there has lost a file, and nobody can tell whose that was
    fs::remove_file(other.join("c.txt")).unwrap();
    assert_eq!(told(&jobs), (vec![jobs.source.clone()], vec![]));
    // both are away, and only one of them was ever there
    away(&other);
    assert_eq!(told(&jobs), (vec![other.clone(), jobs.source.clone()], vec![]));
    assert_eq!(told(&drive), (vec![other.clone(), drive.source.clone()], vec![other.clone()]));
}

/// If a version has been taken out there can be contents that nobody needs any more. When these are damaged every file comes out, but whoever tests the archive hears of it.
#[test]
fn damage_that_nobody_needs() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("nobody"), Content::new("nobody"));
    let (folder, archive, bad_file) = (s.join("in"), s.join("a.furl"), s.join("bad.furl"));
    (0..12).for_each(|i| save(folder.join(format!("stays {i}")), c.make(Kind::Random, 90_000)));
    save(folder.join("goes"), c.make(Kind::Random, 50_000));
    let shot =
        || good(snapshot(&archive, &inputs_in(&folder), &at_level(Level::Fast), NO_PROGRESS, &never()), "a version");
    shot();
    save(folder.join("goes"), "it is gone");
    shot();
    good(drop_versions(&archive, &[1], &at_level(Level::Fast)), "without the first one");
    let (all, sound) = (files_in(&folder), load(&archive));
    let mut quiet = 0;
    for i in 0..60 {
        let (mut bad, at) = (sound.clone(), sound.len() * i / 60);
        bad[at] ^= 1;
        save(&bad_file, &bad);
        let Ok(a) = open_with(&bad_file, "") else { continue };
        if a.info().flaw.is_empty() {
            let to = s.fresh();
            let lost = all_that_is_left(&*a, &all, &to, true).unwrap_or_else(|e| panic!("byte {at}: {e}"));
            remove_all(&to).unwrap();
            quiet += usize::from(lost.is_empty() && a.check().is_err());
        }
    }
    assert!(quiet > 0, "every bad place was needed by somebody, so this says nothing");
}

// ---- all of it together

fn real(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}
/// Of a folder. Windows refuses that as long as anybody has something in there open. Now and then somebody else on the PC has, for some thousandths of a second: one in thirty thousand times also without Furl. But
/// Furl itself must not have, between two jobs or while it asks something.
fn rename(from: &Path, to: &Path) {
    let begin = Instant::now();
    while let Err(e) = fs::rename(from, to) {
        let own = open_below(from);
        assert!(own.is_empty(), "{} cannot be renamed, because this is still open: {own:?}", from.display());
        assert!(begin.elapsed() < Duration::from_secs(5), "{} cannot be renamed: {e}", from.display());
        std::thread::sleep(Duration::from_millis(1));
    }
}
/// What the link itself is really called.
fn real_link(path: &Path) -> Option<PathBuf> {
    Some(real(path.parent()?)?.join(path.file_name()?))
}
fn is_left_out(name: &str, exclude: &[String]) -> bool {
    exclude.iter().any(|x| x == name || x.strip_prefix('*').is_some_and(|end| name.ends_with(end)))
}
/// Behind the name of an input, which counts whatever it is called.
fn has_left_out(name: &str, exclude: &[String]) -> bool {
    name.split('/').skip(1).any(|x| is_left_out(x, exclude))
}

/// Folders on several drives, with links between all of them. The first two are packed.
const DRIVES: [&str; 4] = ["one", "two", "far", "else"];
const PACKED: [&str; 2] = ["one", "two"];
struct World {
    s: Scratch,
    /// Its folder, as it is really called.
    root: PathBuf,
    c: Content,
    /// Those that are none of links, below `s`, also while their drive is away.
    folders: Vec<PathBuf>,
    /// What is in them says where it comes from, also in those that are copies of others or other names of the same file (hard links).
    files: BTreeMap<PathBuf, Vec<u8>>,
    /// Files with several names.
    twins: Vec<Vec<PathBuf>>,
    links: Vec<PathBuf>,
    /// All names of the archive.
    itself: Vec<PathBuf>,
    /// Those that lead to the same file and are none of links.
    hard: Vec<PathBuf>,
    /// What an archive has that does not keep versions so far, and its bytes.
    ordinary: Option<(Files, Vec<u8>)>,
    /// Both folders have the same name in the archive.
    merged: bool,
    /// The last contents of each file that some version has got, if they are packed under one name.
    good: BTreeMap<PathBuf, Vec<u8>>,
    count: usize,
    story: String,
    /// How often something was kept, and why.
    kept: BTreeMap<&'static str, usize>,
}
/// How a snapshot was made, and what became of it.
struct Shot {
    /// What is packed: the first two, and now and then another one, which links lead to as well.
    inputs: Vec<&'static str>,
    exclude: Vec<String>,
    /// None: all links are followed. Otherwise the places outside to which somebody has agreed to go.
    agreed: Option<BTreeSet<PathBuf>>,
    /// Nobody was asked, and nothing outside was wanted.
    stays_inside: bool,
    /// Somebody was shown some links, and wanted none of them.
    declined: bool,
    /// These, as they are really called, below `s`, and what the version before has behind them, whatever way leads there.
    refused: (BTreeSet<PathBuf>, BTreeSet<String>),
    /// A file that somebody else had open.
    locked: Option<PathBuf>,
    /// A drive went away when the files had been listed. It is back now.
    in_between: Option<String>,
    /// Folders whose listing broke off in the middle.
    broken: Vec<PathBuf>,
    stats: Stats,
}
impl Shot {
    /// What nobody could get at. A link that leads back to a folder it lies in is told as well, but all of what is there is packed.
    fn missed(&self) -> impl Iterator<Item = &Path> {
        self.stats.skipped.iter().filter(|x| x.reason.code != Errc::Unsupported).map(|x| &*x.path)
    }
}
/// What there is to say about a name that the version before has.
#[derive(Debug, PartialEq)]
enum State {
    There,
    Deleted,
    /// Out of reach, and it may be back tomorrow.
    Away,
    /// Behind a link that nobody follows this time.
    Declined,
    /// Somebody has said no to a link, and by now nobody can see any more that this is behind it.
    Unsure,
}
impl World {
    fn new(round: usize) -> Self {
        let (s, c) = (Scratch::new("world"), Content::new(&format!("world {round}")));
        let root = real(s.path()).unwrap();
        let (files, story) = (BTreeMap::new(), format!("world {round}"));
        let mut w = Self {
            s,
            root,
            c,
            folders: Vec::new(),
            files,
            twins: Vec::new(),
            links: Vec::new(),
            itself: Vec::new(),
            hard: Vec::new(),
            ordinary: None,
            merged: round % 4 == 3,
            good: BTreeMap::new(),
            count: 0,
            story,
            kept: BTreeMap::new(),
        };
        for drive in DRIVES {
            fs::create_dir(w.s.join(drive)).unwrap();
            w.folders.push(drive.into());
            for _ in 0..2 {
                w.add_folder(drive.into());
            }
        }
        for _ in 0..12 {
            w.write();
        }
        for _ in 0..w.c.rng.below(12) {
            w.link();
        }
        w
    }
    fn is_there(&self, path: &Path) -> bool {
        self.s.join(path.iter().next().unwrap()).exists()
    }
    /// One of those that can be reached.
    fn pick(&mut self, from: &[PathBuf]) -> Option<PathBuf> {
        let there: Vec<_> = from.iter().filter(|x| self.is_there(x)).cloned().collect();
        if there.is_empty() { None } else { Some(self.c.rng.pick(&there).clone()) }
    }
    fn a_folder(&mut self) -> Option<PathBuf> {
        self.pick(&self.folders.clone())
    }
    fn is_behind(path: &Path) -> bool {
        !PACKED.iter().any(|x| path.starts_with(x))
    }
    /// One that only links lead to.
    fn a_folder_behind(&mut self) -> Option<PathBuf> {
        self.pick(&self.folders.iter().filter(|x| Self::is_behind(x)).cloned().collect::<Vec<_>>())
    }
    fn a_file(&mut self) -> Option<PathBuf> {
        self.pick(&self.files.keys().cloned().collect::<Vec<_>>())
    }
    fn tell(&mut self, what: &str) {
        self.story += "; ";
        self.story += what;
    }
    fn add_folder(&mut self, into: PathBuf) {
        let folder = into.join(*self.c.rng.pick(&["a", "b", "omitted"]));
        if fs::create_dir(self.s.join(&folder)).is_ok() {
            self.tell(&format!("+ {}", folder.display()));
            self.folders.push(folder);
        }
    }
    /// A new file, or an old one that changes.
    fn write(&mut self) {
        let Some(folder) = self.a_folder() else { return };
        let file = folder.join(*self.c.rng.pick(&["x", "y", "z.tmp"]));
        self.count += 1;
        // now and then a copy of another file, in this one or beside it
        let other = if self.c.rng.one_in(4) { self.a_file() } else { None };
        let data = match &other {
            Some(other) => self.files[other].clone(),
            None => format!("{} of {}", self.count, file.display()).into_bytes(),
        };
        if fs::symlink_metadata(self.s.join(&file)).is_ok_and(|m| m.is_symlink()) {
            return;
        }
        save(self.s.join(&file), &data);
        // some are read again because they may have changed a moment ago, and others are not
        if self.c.rng.one_in(2) {
            io::set_folder_times(&self.s.join(&file), YEAR_2020 + self.count as u64 * 10_000_000).unwrap();
        }
        let copied = other.map_or(String::new(), |x| format!(", a copy of {}", x.display()));
        self.tell(&format!("{}: {}{copied}", file.display(), self.count));
        // it has changed under all of its names
        for name in self.twins.iter().find(|x| x.contains(&file)).unwrap_or(&vec![file]) {
            self.files.insert(name.clone(), data.clone());
        }
    }
    /// Another name for a file.
    fn add_name(&mut self) {
        let (Some(file), Some(folder)) = (self.a_file(), self.a_folder()) else { return };
        self.count += 1;
        let name = folder.join(format!("h{}", self.count));
        fs::hard_link(self.s.join(&file), self.s.join(&name)).unwrap();
        self.tell(&format!("{} is {}", name.display(), file.display()));
        self.files.insert(name.clone(), self.files[&file].clone());
        match self.twins.iter_mut().find(|x| x.contains(&file)) {
            Some(names) => names.push(name),
            None => self.twins.push(vec![file, name]),
        }
    }
    fn link(&mut self) {
        // links behind others often lie in the folders that are not packed themselves
        let folder = if self.c.rng.one_in(2) { self.a_folder() } else { self.a_folder_behind() };
        let Some(folder) = folder else { return };
        self.count += 1;
        // some are left out by their names
        let leaf = match self.c.rng.below(8) {
            0 | 2 => "omitted".into(),
            1 => "z.tmp".into(),
            // in any order: of several ways to a place the first one is followed
            _ => format!("{}{}", self.c.rng.pick(&["k", "l", "m"]), self.count),
        };
        let link = folder.join(leaf);
        if fs::symlink_metadata(self.s.join(&link)).is_ok() {
            return;
        }
        let to = match self.c.rng.below(4) {
            0 => self.a_file(),
            1 => Some(PathBuf::from("nowhere")),
            2 => self.a_folder(),
            _ => self.a_folder_behind(),
        };
        let Some(to) = to else { return };
        let (there, at) = (self.s.join(&to), self.s.join(&link));
        let is_folder = there.is_dir();
        assert!(if is_folder && self.c.rng.one_in(2) { junction_to(&there, &at) } else { link_to(&there, &at) });
        self.tell(&format!("{} -> {}", link.display(), to.display()));
        self.links.push(link);
    }
    /// Something happens on the disk.
    fn go_on(&mut self, archive: &Path) {
        match self.c.rng.below(16) {
            14 | 15 => self.add_name(),
            0..=3 => self.write(),
            4..=7 => self.link(),
            8 => {
                let Some(file) = self.a_file() else { return };
                fs::remove_file(self.s.join(&file)).unwrap();
                self.files.remove(&file);
                self.twins.iter_mut().for_each(|names| names.retain(|x| *x != file));
                self.tell(&format!("- {}", file.display()));
            }
            9 => {
                let Some(link) = self.pick(&self.links.clone()) else { return };
                let path = self.s.join(&link);
                fs::remove_dir(&path).or_else(|_| fs::remove_file(&path)).unwrap();
                self.links.retain(|x| *x != link);
                self.tell(&format!("- {}", link.display()));
            }
            10 => {
                let Some(folder) = self.a_folder() else { return };
                self.add_folder(folder);
            }
            11 if archive.exists() && self.itself.len() < 4 => {
                let Some(folder) = self.a_folder() else { return };
                self.count += 1;
                let name = folder.join(format!("again{}", self.count));
                let is_link = self.c.rng.one_in(2);
                if is_link {
                    assert!(link_to(archive, &self.s.join(&name)))
                } else {
                    fs::hard_link(archive, self.s.join(&name)).unwrap();
                    self.hard.push(name.clone());
                }
                self.tell(&format!("{} is the archive ({is_link})", name.display()));
                self.itself.push(name);
            }
            _ => {
                let drive = *self.c.rng.pick(&DRIVES);
                self.plug(drive);
            }
        }
    }
    /// A drive goes away, or comes back.
    fn plug(&mut self, drive: &str) {
        let (here, away) = (self.s.join(drive), self.s.join(format!("{drive} (away)")));
        let goes = here.exists();
        if goes {
            rename(&here, &away)
        } else {
            rename(&away, &here)
        }
        self.tell(&format!("{drive} {}", if goes { "is away" } else { "is back" }));
    }
    /// Below `s`, as it is really called.
    fn own(&self, real_path: &Path) -> PathBuf {
        real_path.strip_prefix(&self.root).unwrap().into()
    }

    /// Whether what is there is packed without following links that lead outside, except to where somebody has agreed to go.
    fn is_inside(&self, to: &Path, shot: &Shot) -> bool {
        let named = shot.inputs.iter().filter(|x| !is_left_out(x, &shot.exclude)).map(PathBuf::from);
        let agreed = shot.agreed.iter().flatten().map(|x| self.own(x));
        let is_open = |rest: &Path| !rest.iter().any(|x| is_left_out(x.to_str().unwrap(), &shot.exclude));
        named.chain(agreed).any(|root| to.strip_prefix(root).is_ok_and(is_open))
    }
    /// Whether somebody goes through this link, which leads to something that is there.
    fn goes(&self, to: &Path, shot: &Shot) -> bool {
        // of all links that lead back to the same folder, people only hear of one
        let mut told = shot.stats.skipped.iter().filter(|x| x.reason.code == Errc::Unsupported);
        let leads_back = to.is_dir() && told.any(|x| real(&x.path).as_deref() == Some(to));
        !leads_back && (shot.agreed.is_none() || self.is_inside(&self.own(to), shot))
    }
    /// All files that somebody finds who walks through what is packed, without going to these places.
    fn found(&self, shot: &Shot, but: &BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
        let named = shot.inputs.iter().filter(|x| !is_left_out(x, &shot.exclude));
        let mut open: Vec<PathBuf> = named.filter_map(|x| real(&self.s.join(x))).collect();
        let (mut seen, mut all) = (BTreeSet::new(), BTreeSet::new());
        while let Some(at) = open.pop() {
            if but.iter().any(|x| at.starts_with(x)) || !seen.insert(at.clone()) {
                continue;
            }
            if at.is_file() {
                all.insert(self.own(&at));
                continue;
            }
            for e in fs::read_dir(&at).unwrap().map(|e| e.unwrap()) {
                let (path, is_link) = (e.path(), e.file_type().unwrap().is_symlink());
                if !is_left_out(e.file_name().to_str().unwrap(), &shot.exclude)
                    && let Some(to) = real(&path)
                    && (!is_link || self.goes(&to, shot))
                {
                    open.push(to);
                }
            }
        }
        all
    }
    fn state(&self, name: &str, shot: &Shot) -> State {
        let mut at = self.s.path().to_path_buf();
        let away = if shot.refused.1.contains(name) { State::Unsure } else { State::Away };
        for (i, x) in name.split('/').enumerate() {
            at.push(x);
            let Ok(m) = fs::symlink_metadata(&at) else { return if i == 0 { away } else { State::Deleted } };
            if !m.is_symlink() {
                continue;
            }
            if real_link(&at).is_some_and(|x| shot.refused.0.contains(&self.own(&x))) {
                return State::Declined;
            }
            let follows = match real(&at) {
                Some(to) => self.goes(&to, shot),
                // nobody was asked about it
                None if !shot.stays_inside => return away,
                None => {
                    let to = io::usual_path(&fs::read_link(&at).unwrap());
                    let to = to.strip_prefix(self.s.path()).map_or(to.clone(), Path::to_path_buf);
                    return if self.is_inside(&to, shot) { State::Away } else { State::Declined };
                }
            };
            if !follows {
                return State::Declined;
            }
        }
        State::There
    }

    /// Another version, in one way or another, and then maybe fewer.
    fn step(&mut self, archive: &Path, versions: &mut BTreeMap<u32, Files>) {
        let exclude: &[&str] = match self.c.rng.below(6) {
            0 => &["omitted"],
            1 => &["*.tmp"],
            2 => &["omitted", "*.tmp", "two"],
            _ => &[],
        };
        let exclude: Vec<String> = exclude.iter().map(|x| x.to_string()).collect();
        // What people answer, and what has been shown to them. While they think about it, a drive can go.
        let answers = match self.c.rng.below(6) {
            0..=2 => None,
            3 | 4 => Some([AboutLinks::LeaveOut; 2]),
            _ => Some([AboutLinks::Follow, *self.c.rng.pick(&[AboutLinks::Follow, AboutLinks::LeaveOut])]),
        };
        let stays_inside = answers.is_none() && self.c.rng.one_in(3);
        let locked = match self.c.rng.below(6) {
            0 => self.a_file(),
            1 => self.pick(&self.files.keys().filter(|x| Self::is_behind(x)).cloned().collect::<Vec<_>>()),
            _ => None,
        };
        // not one with an open file, or with the archive
        let leaves = if self.c.rng.one_in(2) { Some(*self.c.rng.pick(&DRIVES[1..])) } else { None };
        let is_open = |x: &str| {
            let names = self.twins.iter().find(|names| locked.as_ref().is_some_and(|file| names.contains(file)));
            locked.iter().chain(names.into_iter().flatten()).any(|file| file.starts_with(x))
        };
        let leaves = leaves.filter(|x| !is_open(x) && self.s.join(x).exists());
        let leaves = leaves.map(|x| [self.s.join(x), self.s.join(format!("{x} (away)"))]);
        // while somebody is asked, or later, when everything has been listed and nothing has been read
        let later = answers.is_none() || (answers.unwrap()[0] == AboutLinks::LeaveOut && self.c.rng.one_in(2));
        let gone = leaves.clone();
        let go = move || {
            if let Some([here, away]) = &gone {
                rename(here, away);
            }
        };
        let (agreed, declined) = (Arc::new(Mutex::new(BTreeSet::new())), Arc::new(AtomicBool::new(false)));
        let refused = Arc::new(Mutex::new((BTreeSet::new(), BTreeSet::new())));
        let nothing = Files::new();
        let before = match &self.ordinary {
            Some((files, _)) => files.clone(),
            None => versions.values().last().unwrap_or(&nothing).clone(),
        };
        let links_outside = match answers {
            None if stays_inside => LinksOutside::LeaveOut,
            None => LinksOutside::Follow,
            Some(answers) => {
                let (agreed, declined, refused) = (agreed.clone(), declined.clone(), refused.clone());
                let (root, top, go) = (self.root.clone(), self.s.path().to_path_buf(), go.clone());
                let names: Vec<String> = before.keys().cloned().collect();
                LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], more| {
                    let answer = answers[usize::from(more)];
                    match answer {
                        AboutLinks::Follow => agreed.lock().unwrap().extend(links.iter().map(|x| real(&x.to).unwrap())),
                        _ => {
                            declined.store(true, Relaxed);
                            let own = |x: &Path| x.strip_prefix(&root).unwrap().to_path_buf();
                            let links: BTreeSet<PathBuf> =
                                links.iter().map(|x| own(&real_link(&x.path).unwrap())).collect();
                            let is_behind = |name: &&String| {
                                let mut at = top.clone();
                                name.split('/').any(|x| {
                                    at.push(x);
                                    real_link(&at).is_some_and(|x| links.contains(&own(&x)))
                                })
                            };
                            let names = names.iter().filter(is_behind).cloned().collect();
                            *refused.lock().unwrap() = (links, names);
                        }
                    }
                    match (more, later) {
                        (false, false) => go(),
                        (false, true) => when_listed("bell", go.clone()),
                        _ => {}
                    }
                    answer
                }))
            }
        };
        let options = CreateOptions {
            links_outside,
            exclude: exclude.clone(),
            threads: 1 + self.c.rng.below(4) as u32,
            read_all: self.c.rng.one_in(8),
            ..at_level(Level::Fast)
        };
        // a copy of it, which will not always be there
        if let (Some(file), true, Some(folder)) = (&locked, self.c.rng.one_in(2), self.a_folder()) {
            self.count += 1;
            let (name, data) = (folder.join(format!("c{}", self.count)), self.files[file].clone());
            save(self.s.join(&name), &data);
            self.tell(&format!("{} is a copy of {}", name.display(), file.display()));
            self.files.insert(name, data);
        }
        let lock = locked.as_ref().and_then(|x| keep_away_from(&self.s.join(x)));
        let locked = locked.filter(|_| lock.is_some()).and_then(|x| real(&self.s.join(x)));
        let stop = never();
        if self.c.rng.one_in(6) {
            let (stop, delay) = (stop.clone(), Duration::from_micros(self.c.rng.below(6000) as u64));
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                stop.stop();
            });
        }
        let is_open = locked.as_ref().map_or(String::new(), |x| format!(", {} is open", self.own(x).display()));
        let answered = answers.map_or(String::new(), |x| format!(", {x:?}"));
        self.tell(&format!("snapshot with {:?}{answered}, without {exclude:?}{is_open}", options.links_outside));
        let mut packed = PACKED.to_vec();
        if self.c.rng.one_in(4) {
            packed.push(self.c.rng.pick(&DRIVES[2..]));
            self.tell(&format!("with {packed:?}"));
        }
        let name_of = |x: &str| if self.merged && PACKED.contains(&x) { "both".to_string() } else { x.to_string() };
        let inputs = packed.iter().map(|x| input(self.s.join(x), &name_of(x)));
        let inputs: Vec<Input> = inputs.chain([self.s.join("last").into()]).collect();
        let breaks_off = self.c.rng.one_in(6).then(|| *self.c.rng.pick(&["a", "b", "x", "y"]));
        if let Some(name) = breaks_off {
            self.tell(&format!("listings break off at {name}"));
        }
        let listing = breaks_off.map(BrokenListing::at);
        if answers.is_none() {
            when_listed("bell", go);
        }
        let r = snapshot(archive, &inputs, &options, NO_PROGRESS, &stop);
        never_mind();
        drop((lock, listing));
        let mut in_between = None;
        if let Some([here, away]) = leaves.filter(|x| !x[0].exists()) {
            let when = if later { "when all was listed" } else { "while somebody was asked" };
            let drive = here.file_name().unwrap().to_str().unwrap().to_string();
            self.tell(&format!("{drive} went away {when}"));
            if later {
                rename(&away, &here);
                in_between = Some(drive);
            }
        }
        match r {
            Err(e) => {
                assert_eq!(e.code, Errc::Cancelled, "{}: {e}", self.story);
                self.tell("cancelled");
            }
            Ok(stats) => {
                let number = stats.version.as_ref().unwrap().number;
                let now = self.contents(archive, number);
                let agreed = (stays_inside || answers.is_some()).then(|| agreed.lock().unwrap().clone());
                let broken = stats.skipped.iter().filter(|x| x.reason.code == Errc::Io).map(|x| x.path.clone());
                let broken: Vec<PathBuf> = broken.collect();
                assert!(broken.is_empty() || breaks_off.is_some(), "{}: {broken:?}", self.story);
                let declined = declined.load(Relaxed);
                let refused = refused.lock().unwrap().clone();
                let shot = Shot {
                    inputs: packed,
                    exclude,
                    agreed,
                    stays_inside,
                    declined,
                    refused,
                    locked,
                    in_between,
                    broken,
                    stats,
                };
                if let Some((files, bytes)) = self.ordinary.take() {
                    // it is the first version now, in a new file, and its other names lead to the old one
                    versions.insert(number - 1, files);
                    for name in core::mem::take(&mut self.hard) {
                        self.itself.retain(|x| *x != name);
                        self.files.insert(name, bytes.clone());
                    }
                }
                let kept = if self.merged {
                    self.judge_merged(&before, &now, &shot)
                } else {
                    self.judge(&before, &now, &shot)
                };
                kept.into_iter().for_each(|why| *self.kept.entry(why).or_default() += 1);
                versions.insert(number, now);
                // as the command line does it
                let keep = self.c.rng.below(4);
                if keep != 0 && shot.stats.stale.is_none() && versions.len() > keep {
                    let gone: Vec<u32> = versions.keys().copied().take(versions.len() - keep).collect();
                    good(drop_versions(archive, &gone, &at_level(Level::Fast)), &self.story);
                    versions.retain(|n, _| !gone.contains(n));
                    self.tell(&format!("without {gone:?}"));
                }
            }
        }
        // all that anybody can still ask for is as it was
        if versions.is_empty() {
            // on another PC there is a file before the first version, see `elsewhere::snapshot`
            let is_empty = || open_with(archive, "").is_err_and(|e| e.detail == NO_VERSION_YET);
            let is_there = archive.exists() && !(elsewhere::is_everywhere() && is_empty());
            return assert_eq!(is_there, self.ordinary.is_some(), "{}", self.story);
        }
        let there: Vec<u32> =
            good(open_with(archive, ""), &self.story).info().versions.iter().map(|v| v.number).collect();
        assert!(there.iter().eq(versions.keys()), "{}: {there:?}", self.story);
        for number in [*self.c.rng.pick(&there), *there.last().unwrap()] {
            same_files(
                &self.contents(archive, number),
                &versions[&number],
                &format!("{}, version {number}", self.story),
            );
        }
    }
    fn contents(&self, archive: &Path, number: u32) -> Files {
        let a = good(open_at(archive, number, ""), &self.story);
        let files = a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder() && e.path != "last/bell");
        files.map(|(i, e)| (e.path.clone(), good(a.whole(i), &self.story))).collect()
    }

    /// `before`: what the last version has.
    fn judge(&self, before: &Files, now: &Files, shot: &Shot) -> BTreeSet<&'static str> {
        let what = &self.story;
        let found = self.found(shot, &BTreeSet::new());
        // under which name does not matter, but copies elsewhere do not count: they may be gone tomorrow
        let of_a_place = |(name, data)| Some((self.own(&real(&self.s.join(name))?), data));
        let all: BTreeSet<(PathBuf, &Vec<u8>)> = now.iter().filter_map(of_a_place).collect();
        // What nobody could read, although it is there: somebody had it open, or its drive was gone for a moment. The last good copy of these stays, too.
        let told: BTreeSet<&Path> = shot.missed().collect();
        let unread: BTreeSet<PathBuf> = told.iter().filter_map(|x| real(x)).collect();
        let is_unread = |name: &str| told.contains(&*self.s.join(name)) && self.state(name, shot) == State::There;
        // whoever looked for it when that drive was away could not get there, and could not see either whether it has been deleted
        let goes_through_the_gone = |path: &Path| {
            let is_there = |at: &Path| shot.in_between.as_ref().is_some_and(|x| self.own(at).starts_with(x));
            path.ancestors().filter_map(real).filter(|x| x.starts_with(&self.root)).any(|x| is_there(&x))
        };
        // nobody knows what else is in there, or what has been deleted, and links in there have not been seen
        let is_in_broken = |name: &str| shot.broken.iter().any(|x| self.s.join(name).starts_with(x));
        // the same file, or the same folder, but somebody has gone there through another link this time
        let is_elsewhere = |name: &str| {
            let there = self.s.join(name).ancestors().find_map(real).unwrap();
            let is_broken = shot.broken.iter().filter_map(|x| real(x)).any(|x| there.starts_with(x));
            (is_broken || unread.iter().any(|x| there.starts_with(x)))
                && ![State::Declined, State::Unsure].contains(&self.state(name, shot))
        };
        assert!(
            shot.locked.is_some() || shot.in_between.is_some() || unread.iter().all(|x| x.is_dir()),
            "{what}: {unread:?}"
        );
        // everything that is there is packed, under one name or another
        for file in &self.found(shot, &unread) {
            let is_known = self.files.get(file).is_some_and(|data| all.contains(&(file.clone(), data)));
            let is_told = self.itself.contains(file);
            assert!(
                is_known || is_told || !shot.broken.is_empty(),
                "{what}: {} is missing, and nobody says so",
                file.display()
            );
        }
        let mut stays = shot.inputs.iter().any(|x| !is_left_out(x, &shot.exclude) && !self.s.join(x).exists());
        for (name, data) in now {
            assert!(!has_left_out(name, &shot.exclude), "{what}: {name} should be left out");
            let file = real(&self.s.join(name)).map(|x| self.own(&x));
            let is_new = file.is_some_and(|x| found.contains(&x) && self.files.get(&x) == Some(data));
            if !is_new || is_unread(name) {
                assert_eq!(before.get(name), Some(data), "{what}: where does {name} come from?");
                let state = self.state(name, shot);
                assert!(
                    [State::Away, State::Unsure].contains(&state)
                        || is_unread(name)
                        || is_in_broken(name)
                        || is_elsewhere(name)
                        // whatever links in there lead to
                        || told.iter().any(|x| self.s.join(name).starts_with(x))
                        || goes_through_the_gone(&self.s.join(name)),
                    "{what}: {name} is {state:?}, but still in there"
                );
                stays = true;
            }
        }
        // the last good copy of what nobody can read at the moment
        let mut kept = BTreeSet::new();
        for (name, data) in before.iter().filter(|(name, _)| !has_left_out(name, &shot.exclude)) {
            let input = name.split('/').next().unwrap();
            let is_away = self.state(name, shot) == State::Away;
            if is_left_out(input, &shot.exclude) || !shot.inputs.contains(&input) {
                continue;
            }
            if is_in_broken(name) && !shot.refused.1.contains(name) {
                assert!(now.contains_key(name), "{what}: the last copy of {name} is gone");
                kept.insert("a listing broke off");
            } else if is_away || is_unread(name) {
                assert_eq!(now.get(name), Some(data), "{what}: the last copy of {name} is gone");
                kept.insert(match () {
                    () if shot.in_between.is_some() => "a drive went away meanwhile",
                    () if is_unread(name) => "a file was open",
                    () if !self.s.join(input).exists() => "a drive was away",
                    () if shot.declined => "a link while others were declined",
                    () => "a link",
                });
            } else if let Some(file) = real(&self.s.join(name)).filter(|_| is_elsewhere(name)) {
                let file = self.own(&file);
                let is_there = |data| now.get(name) == Some(data) || all.contains(&(file.clone(), data));
                assert!(
                    is_there(data) || self.files.get(&file).is_some_and(is_there),
                    "{what}: the last copy of {name} is gone, which is packed under another name"
                );
                kept.insert("another link leads there");
            }
        }
        let stale = shot.stats.stale.as_deref();
        assert!(!stays || stale.is_some(), "{what}: earlier versions have to stay");
        // whatever is named as a reason for that is out of reach, and be it only a folder in there
        let is_near = |x: &Path| unread.iter().any(|y| x.starts_with(y) || y.starts_with(x));
        let is_reason = |x: &Path| told.contains(x) || real(x).is_none_or(|x| is_near(&x)) || goes_through_the_gone(x);
        assert!(stale.is_none_or(is_reason), "{what}: earlier versions stay because of {stale:?}");
        kept
    }
}

impl World {
    /// The same if both folders have one name in the archive. Then no name says whose file it is, but what is in it does.
    fn judge_merged(&mut self, before: &Files, now: &Files, shot: &Shot) -> BTreeSet<&'static str> {
        let what = self.story.clone();
        let found = self.found(shot, &BTreeSet::new());
        let all: BTreeSet<&Vec<u8>> = now.values().collect();
        let told: Vec<&Path> = shot.missed().collect();
        for file in &self.found(shot, &told.iter().filter_map(|x| real(x)).collect()) {
            let is_known = self.files.get(file).is_some_and(|data| all.contains(data));
            let is_known = is_known || self.itself.contains(file) || !shot.broken.is_empty();
            assert!(is_known, "{what}: {} is missing, and nobody says so", file.display());
        }
        let new: BTreeSet<&Vec<u8>> = found.iter().filter_map(|x| self.files.get(x)).collect();
        for (name, data) in now {
            assert!(!has_left_out(name, &shot.exclude), "{what}: {name} should be left out");
            assert!(new.contains(data) || before.values().any(|x| x == data), "{what}: where does {name} come from?");
        }
        let mut kept = BTreeSet::new();
        // of what lies in the two folders themselves, whatever links lead to
        let left_out = |x: &Path| x.iter().any(|x| is_left_out(x.to_str().unwrap(), &shot.exclude));
        self.good.retain(|file, data| {
            if left_out(file) {
                return false;
            }
            let path = self.s.join(file);
            let is_away = !self.s.join(file.iter().next().unwrap()).exists();
            if !is_away && !told.iter().any(|x| path.starts_with(x)) {
                return false; // it has been read just now, or deleted
            }
            let is_read = !shot.broken.is_empty() && self.files.get(file).is_some_and(|x| all.contains(x));
            assert!(all.contains(data) || is_read, "{what}: the last copy of {} is gone", file.display());
            assert!(shot.stats.stale.is_some() || new.contains(data), "{what}: earlier versions have to stay");
            kept.insert("two folders of one name");
            !is_read // otherwise nobody knows which of the two it is
        });
        for file in found.iter().filter(|x| PACKED.iter().any(|input| x.starts_with(input)) && !left_out(x)) {
            let is_told = told.iter().any(|x| self.s.join(file).starts_with(x));
            if let Some(data) = self.files.get(file).filter(|_| !is_told) {
                self.good.insert(file.clone(), data.clone());
            }
        }
        kept
    }
}

/// Links, drives that come and go, names that are left out, files that others have open, other names of the archive itself and of other files, copies, two folders of the same name, an ordinary archive that begins to keep versions, jobs that are cancelled, and earlier versions that are forgotten: each of
/// these works by itself, but backups were lost when some of them came together. Here all of it comes together, at random. Whatever happens, everything that is there is in the next version, nothing
/// else is, and the last good copy of a file stays for as long as nobody can say that it was deleted or left out on purpose.
/// In four parts, which can run at the same time.
#[test]
fn links_and_all_else_together_1() {
    links_and_all_else_together(0);
}
#[test]
fn links_and_all_else_together_2() {
    links_and_all_else_together(1);
}
#[test]
fn links_and_all_else_together_3() {
    links_and_all_else_together(2);
}
#[test]
fn links_and_all_else_together_4() {
    links_and_all_else_together(3);
}
fn links_and_all_else_together(part: usize) {
    let _alone = alone();
    {
        let s = Scratch::new("may-link");
        save(s.join("file"), "");
        // `rename` relies on this
        let open = fs::File::open(s.join("file")).unwrap();
        assert_eq!(open_below(s.path()), [real(&s.join("file")).unwrap()]);
        drop(open);
        assert!(open_below(s.path()).is_empty());
        if HAS_LINKS || !link_to(&s.join("file"), &s.join("link")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
    }
    let mut kept: BTreeMap<&str, usize> = BTreeMap::new();
    for round in (part..or_long(20, 600)).step_by(4) {
        let mut w = World::new(round);
        w.itself.push((*w.c.rng.pick(&["one/v.furl", "v.furl"])).into());
        let archive = w.s.join(&w.itself[0]);
        save(w.s.join("last/bell"), "");
        let mut versions: BTreeMap<u32, Files> = BTreeMap::new();
        if w.c.rng.one_in(3) {
            // an ordinary archive in the beginning, of something else
            save(w.s.join("notes"), "notes");
            good(make(&archive, &[w.s.join("notes").into()], &at_level(Level::Fast)), "an ordinary one");
            w.ordinary = Some((files([("notes", "notes")]), load(&archive)));
        }
        for _ in 0..10 {
            for _ in 0..w.c.rng.below(5) {
                w.go_on(&archive);
            }
            if !archive.parent().unwrap().exists() {
                w.plug("one");
            }
            w.step(&archive, &mut versions);
        }
        w.kept.iter().for_each(|(why, n)| *kept.entry(why).or_default() += n);
    }
    println!("{kept:?}");
}
