//! Archives that keep versions of what is in them: whatever happens, every version comes back as it was.
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};

use furl_engine::archive::group::PATIENCE;
use furl_engine::archive::io::{self, IN_USE, never_map};
use furl_engine::*;
use furl_tests::system::{add_peculiar_files, keep_away_from};
use furl_tests::*;

/// One test at a time: some change how the engine goes about its work.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    ONE.lock().unwrap_or_else(|e| e.into_inner())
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
        let (how, new) = (self.c.rng.below(12), self.new_path());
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
        let some = *trees.keys().nth(desk.c.rng.below(trees.len())).unwrap();
        for n in [some, *trees.keys().last().unwrap()] {
            is_as_it_was(&s, &archive, n, &o.password, &trees[&n], what);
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
    live_with_it("levels", |round| at_level(Level::ALL[round % 4]), or_long(12, 60));
}
#[test]
fn versions_without_mappings() {
    let _alone = alone();
    PATIENCE.text.store(0, Relaxed);
    PATIENCE.file.store(0, Relaxed);
    PATIENCE.folder.store(0, Relaxed);
    never_map(true);
    live_with_it("unmapped", |_| at_level(Level::Balanced), or_long(8, 40));
    never_map(false);
    PATIENCE.file.store(48 << 10, Relaxed);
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
    // a change that neither size nor date tell of: only who reads everything notices
    let (mut data, time) = (load(&a), look(&desk.folder)["a.txt"].modified);
    data[100] ^= 1;
    save(&a, &data);
    io::set_folder_times(&a, time).unwrap();
    assert_eq!(good(keep(&archive, &desk.folder, &o), "in secret").version.unwrap().read, 0);
    let r = good(keep(&archive, &desk.folder, &CreateOptions { read_all: true, ..o }), "all read");
    assert!(r.version.unwrap().read > 10_000);
    is_as_it_was(&s, &archive, 7, "", &desk.settle(), "what was changed in secret");
}

/// Files that have changed while a snapshot was made have a date that says nothing.
/// Files with another date that have not changed are not stored again. Nobody may copy from the places that they had in memory, not even a byte
/// that happens to be the same.
#[test]
fn beside_files_that_stay() {
    let _alone = alone();
    let s = Scratch::new("beside");
    for level in [Level::Fast, Level::Balanced, Level::Maximum] {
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
#[test]
fn files_of_this_moment() {
    let _alone = alone();
    let s = Scratch::new("moment");
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    save(folder.join("x"), "one");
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
                for _ in 0..or_long(10, 60) {
                    match keep(archive, &folder, &at_level(Level::Fast)) {
                        Ok(r) => assert!(made.lock().unwrap().insert(r.version.unwrap().number, t).is_none()),
                        Err(e) => assert_eq!((e.code, e.os_code), (Errc::AccessDenied, IN_USE[0]), "{e}"),
                    }
                }
            });
        }
    });
    let (made, a) = (made.into_inner().unwrap(), good(open_with(&archive, ""), "open"));
    assert!(made.len() > 4 && a.info().versions.iter().map(|v| v.number).eq(made.keys().copied()));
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
    for level in [Level::Fast, Level::Balanced, Level::Maximum] {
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

/// What is packed inside of a file is remembered like a file, and looked up like one: whether it comes packed first or plain, and whoever has packed it.
#[test]
fn contents_of_packed_files_are_known() {
    let _alone = alone();
    let s = Scratch::new("contents");
    let mut c = Content::new("contents");
    let digits: Vec<u8> = (0..400_000).map(|_| b"0123456789abcdef"[c.rng.below(16)]).collect();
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
                assert!(!a.info().damaged, "{what}: it is not damage");
                drop(a);
                is_as_it_was(&s, &bad, *n, password, &trees[*n as usize - 1], what);
                // and life goes on
                let r = good(keep(&bad, &desk.folder, &o), what);
                assert_eq!(r.version.unwrap().number, number, "{what}");
                assert!(r.skipped.is_empty() && fs::metadata(&bad).unwrap().len() == r.bytes_packed, "{what}");
                is_as_it_was(&s, &bad, number, password, &trees[number as usize - 1], what);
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
