//! Furl's own archives through the public interface: packed in every way there is, changed, damaged, interrupted.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use furl_engine::archive::attributes::{NOT_SEEN, is_same_file, mode_of};
use furl_engine::archive::container::Container;
use furl_engine::archive::contents::thread_count;
use furl_engine::archive::group::PATIENCE;
use furl_engine::archive::index::{Codec, TARGETS, Vintage, WITH_SIDE};
use furl_engine::archive::io::{
    BadDisk, CASE_MATTERS, Disk, File, HAS_LINKS, IN_USE, View, never_map, part_size, pretend, pretend_bad, repair,
    set_part_size,
};
use furl_engine::archive::program::{MARK, PLACE, Settings, settings_of};
use furl_engine::archive::read::{FAULTY, KEEP_AT_MOST};
use furl_engine::archive::salvage;
use furl_engine::base::SLACK;
use furl_engine::base::hash::hash_leaf;
use furl_engine::card::{Program, has_failed};
use furl_engine::codec::lz::{self, MOST_SAMPLES};
use furl_engine::*;
use furl_tests::system::{
    LOCKS_FILES, busy_time, hide_link, junction_to, link_to, modified, open_to_write, set_attributes, write_at,
};
use furl_tests::*;

/// One test at a time: they use all processors as it is, and some change how the engine goes about its work.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    set_part_size(1 << 20); // so that many files have several
    guard
}

/// Tests that take long and consist of parts which need nothing of each other: a test for each, so that they can run at the same time.
macro_rules! one_for_each {
    ($with:ident: $($name:ident $what:expr;)+) => { $(#[test] fn $name() { $with($what); })+ };
}

/// f(0) to f(n - 1), several at the same time.
fn side_by_side<T: Send>(n: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let work =
        || core::iter::from_fn(|| Some(next.fetch_add(1, Relaxed)).filter(|i| *i < n)).map(|i| (i, f(i))).collect();
    let mut all: Vec<(usize, T)> = thread::scope(|scope| {
        let hands: Vec<_> = (0..n.min(12)).map(|_| scope.spawn(work)).collect();
        hands.into_iter().flat_map(|h| -> Vec<_> { h.join().unwrap() }).collect()
    });
    all.sort_by_key(|x| x.0);
    all.into_iter().map(|x| x.1).collect()
}

/// All ways to pack. What the standard level does depends on how large the files are, how much there is of them, and how much text, so that
/// one comes four times.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Way {
    Store,
    Fast,
    Balanced,
    /// As for large files.
    Little,
    /// As for much text.
    Much,
    /// As for a large folder, if there are several groups.
    Folder,
    Maximum,
    Ultra,
}
use Way::*;
const WAYS: [Way; 8] = [Store, Fast, Balanced, Little, Much, Folder, Maximum, Ultra];
impl Way {
    fn level(self) -> Level {
        match self {
            Store => Level::Store,
            Fast => Level::Fast,
            Maximum => Level::Maximum,
            Ultra => Level::Ultra,
            _ => Level::Balanced,
        }
    }
    fn options(self) -> CreateOptions {
        let (file, folder) = match self {
            Little | Much => (0, 0),
            Folder => (0, u64::MAX),
            _ => (48 << 10, 2 << 20),
        };
        PATIENCE.file.store(file, Relaxed);
        PATIENCE.few.store(if file == 0 { 0 } else { 8 << 20 }, Relaxed);
        PATIENCE.folder.store(folder, Relaxed);
        PATIENCE.random.store(if self == Folder { 101 } else { 15 }, Relaxed);
        PATIENCE.text.store(if self == Much { 0 } else { 64 << 20 }, Relaxed);
        PATIENCE.packed.store(if self == Much { 0 } else { 64 << 20 }, Relaxed);
        // as usual, or as if it took no time to open what is packed
        let [content, share, ratio] = if self == Much { [16 << 20, 8, 64] } else { [1 << 30, 1, u64::MAX] };
        PATIENCE.content.store(content, Relaxed);
        PATIENCE.share.store(share, Relaxed);
        PATIENCE.ratio.store(ratio, Relaxed);
        at_level(self.level())
    }
}

#[test]
fn a_folder_with_everything() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("tree"), Content::new("tree"));
    let folder = s.join("in");
    some_files(&folder, &mut c, 60, 900_000);
    fs::create_dir_all(folder.join("empty folder/nested")).unwrap();
    save(folder.join("nothing"), "");
    let same = c.make(Kind::Random, 300_000);
    save(folder.join("docs/same.bin"), &same);
    save(folder.join("src/same again.bin"), &same);
    save(folder.join("locked.txt"), c.make(Kind::Text, 5000));
    set_attributes(&folder.join("locked.txt"), true, true);
    let deep =
        (0..12).fold(folder.clone(), |deep, _| deep.join("a rather long folder name to get beyond the old limit"));
    save(deep.join("at the bottom.txt"), c.make(Kind::Text, 2000));
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
    // reading through a password
    let options = CreateOptions { password: "pass wörd".into(), ..Balanced.options() };
    round_trip(&s, &folder, &options, "encrypted");
}

#[test]
fn every_size() {
    every_size_with("sizes", &[Store, Fast, Balanced, Little]);
}
#[test]
fn every_size_for_much_text_and_large_folders() {
    every_size_with("more sizes", &[Much, Folder]);
}
#[test]
fn every_size_for_the_highest_levels() {
    every_size_with("most sizes", &[Maximum, Ultra]);
}
fn every_size_with(name: &str, ways: &[Way]) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new(name), Content::new(name));
    let mut sizes: BTreeSet<usize> = (0..70).collect();
    for p in [128, 256, 512, 1024, 4096, 16384, 32768, 40960, 65536, 262144, 1 << 20, 3 << 19, 1 << 21, 1 << 22] {
        sizes.extend([-65, -64, -63, -1, 0, 1, 63, 64, 65].map(|d| (p + d) as usize));
    }
    if quick() {
        let mut kept = |n: usize| n <= 70 || c.rng.one_in(if n < 100_000 { 3 } else { 6 });
        sizes.retain(|&n| kept(n));
    }
    // beyond the largest pieces and blocks
    sizes.extend([5_900_000, 9_000_001, 17_000_000]);
    let (file, archive) = (s.join("one"), s.join("one.furl"));
    for &way in ways {
        if way == Store && quick() {
            continue;
        }
        for &n in &sizes {
            for _ in 0..or_long(1, 3) {
                let kind = *c.rng.pick(&Kind::ALL);
                let (data, what) = (c.make(kind, n), format!("{way:?}, {n} bytes of {kind:?}"));
                save(&file, &data);
                good(make(&archive, &[input(&file, "f")], &way.options()), &what);
                let a = good(open_with(&archive, ""), &what);
                assert!(good(a.whole(0), &what) == data, "{what}: content differs");
                if n > 100 {
                    let part = 1 + c.rng.below(n);
                    let begin = good(a.read(0, part as u64), &what);
                    assert!(begin == data[..part], "{what}: the first {part} bytes");
                }
            }
        }
    }
}

#[test]
fn passwords() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("passwords"), Content::new("passwords"));
    save(s.join("in/secretname.txt"), c.make(Kind::Text, 200_000));
    let (archive, word) = (s.join("locked.furl"), "correct horse");
    let options = CreateOptions { password: word.into(), ..Balanced.options() };
    good(pack(&archive, &s.join("in"), &options), "create");
    fails(open_with(&archive, ""), Errc::PasswordRequired, "no password");
    fails(open_with(&archive, "wrong"), Errc::WrongPassword, "wrong password");
    good(open_with(&archive, word).and_then(|a| a.extract_all(&s.fresh())), "right password");
    let raw = load(&archive);
    assert!(!raw.windows(10).any(|w| w == b"secretname"), "names are encrypted");
    // damage must not pass as a wrong password or go unnoticed
    let bad_file = s.join("bad.furl");
    for i in 0..or_long(20, 200) {
        let mut bad = raw.clone();
        let at = 40 + c.rng.below(bad.len() - 40);
        bad[at] ^= 1 + c.rng.below(255) as u8;
        save(&bad_file, bad);
        let sound = open_with(&bad_file, word).and_then(|a| a.check());
        assert!(sound.is_err(), "damage at {at} is not found, try {i}");
    }
    // changing an encrypted archive keeps the password
    save(s.join("more.txt"), c.make(Kind::Text, 1000));
    let request = UpdateRequest { add: vec![s.join("more.txt").into()], ..Default::default() };
    fails(change(&archive, &request, &Balanced.options()), Errc::PasswordRequired, "update without password");
    good(change(&archive, &request, &options), "update");
    fails(open_with(&archive, ""), Errc::PasswordRequired, "still locked");
    let a = good(open_with(&archive, word), "open after update");
    assert_eq!(a.entries().len(), 2);
    good(a.check(), "test after update");
}

/// Whoever does not know the password can make all checksums right. From version 5 of the format on the index has been encrypted along with the header, so nobody can lead to another place either.
/// Before that, a copy of the index somewhere else was as good as the index.
#[test]
fn a_header_that_somebody_has_changed() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("changed-header"), Content::new("changed-header"));
    save(s.join("in/letter.txt"), c.make(Kind::Text, 50_000));
    let options = CreateOptions { password: "secret".into(), ..Fast.options() };
    let archive = good(pack(s.join("a.furl"), &s.join("in"), &options), "create").archive;
    let old = load("tests/released/1.4.1-3-source-secret.furl");
    for (name, sound) in [("new", load(&archive)), ("old", old)] {
        let number = |at: usize| u64::from_le_bytes(sound[at..at + 8].try_into().unwrap()) as usize;
        let (at, size) = (number(16), number(24));
        let with = |what: &str, change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = sound.clone();
            change(&mut bytes);
            let check = hash_leaf(&bytes[..56], 0);
            bytes[56..64].copy_from_slice(&check.to_le_bytes());
            let path = s.join(format!("{name}, {what}.furl"));
            save(&path, bytes);
            open_with(&path, "secret").and_then(|a| a.check())
        };
        good(with("as it was", &|_| ()), name);
        let elsewhere = with("another place", &|b| {
            b.extend_from_slice(&sound[at..at + size]);
            b[16..24].copy_from_slice(&(sound.len() as u64).to_le_bytes());
        });
        if name == "new" {
            fails(elsewhere, Errc::WrongPassword, "the index lies elsewhere");
            assert_eq!(sound[7], 5);
            for version in 1..5 {
                // there was nothing yet where it says which Furl has written it
                let older = |b: &mut Vec<u8>| {
                    b[7] = version;
                    b[9..12].fill(0);
                };
                fails(with(&format!("version {version}"), &older), Errc::WrongPassword, "an older version");
            }
            fails(with("another Furl", &|b| b[9] ^= 1), Errc::WrongPassword, "that another one has written it");
        } else {
            good(elsewhere, "nobody can tell in old archives");
            fails(with("version 5", &|b| b[7] = 5), Errc::WrongPassword, "a newer version");
        }
    }
}

/// Up to 1.5.5 a password for something new in an archive that has none was taken, and everything stored openly.
#[test]
fn a_password_for_an_archive_without_one() {
    let _alone = alone();
    let s = Scratch::new("no-password");
    let (letter, secret) = (b"nothing special".repeat(20), b"what nobody may see".repeat(20));
    save(s.join("in/letter.txt"), &letter);
    save(s.join("new/secretname.txt"), &secret);
    let locked = CreateOptions { password: "correct horse".into(), ..Balanced.options() };
    let add = UpdateRequest { add: inputs_in(&s.join("new")), ..Default::default() };
    let take = |archive: &Path, o: &CreateOptions| {
        snapshot(archive, &inputs_in(&s.join("new")), o, NO_PROGRESS, &never()).map(|_| ())
    };
    for keeps in [false, true] {
        let (archive, what) = (s.join("plain.furl"), format!("keeps versions: {keeps}"));
        good(pack(&archive, &s.join("in"), &Balanced.options()), &what);
        if keeps {
            good(take(&archive, &Balanced.options()), &what);
        }
        let before = load(&archive);
        for r in [change(&archive, &add, &locked).map(|_| ()), take(&archive, &locked)] {
            let e = fails(r, Errc::InvalidArgument, &what);
            assert!(e.to_string().contains("isn't encrypted"), "{what}: {e}");
            assert!(load(&archive) == before, "{what}: it was changed");
        }
        // where nothing is added a password that is not needed does no harm, as when somebody opens the archive
        let remove = UpdateRequest { remove: vec!["letter.txt".into()], ..Default::default() };
        good(open_with(&archive, "correct horse"), &what);
        good(change(&archive, &add, &Balanced.options()), &what);
        good(change(&archive, &remove, &locked), &what);
        let to = s.fresh();
        good(good(open_with(&archive, ""), &what).extract_all(&to), &what);
        same_files(&files_in(&to), &files([("secretname.txt", &secret)]), &what);
    }
    // these can do it
    for name in names_of_kinds().into_iter().filter(|name| ["a.zip", "a.7z"].contains(name)) {
        let archive = s.join(name);
        good(pack(&archive, &s.join("in"), &Balanced.options()), name);
        good(change(&archive, &add, &locked), name);
        let to = s.fresh();
        let without = open_with(&archive, "").and_then(|a| a.extract_all(&to));
        assert!(without.is_err() || !to.join("secretname.txt").exists(), "{name}: it is open to everybody");
        let to = s.fresh();
        good(good(open_with(&archive, "correct horse"), name).extract_all(&to), name);
        same_files(&files_in(&to), &files([("letter.txt", &letter), ("secretname.txt", &secret)]), name);
    }
}

#[test]
fn changes() {
    let _alone = alone();
    change_at_random("update", Balanced);
}
/// Groups stay for as long as somebody needs something of them, if only another group.
fn change_in_small_groups(way: Way) {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    change_at_random("update groups", way);
}
one_for_each! { change_in_small_groups:
    changes_when_groups_copy_from_others_fast Fast;
    changes_when_groups_copy_from_others_maximum Maximum;
    changes_when_groups_copy_from_others_ultra Ultra;
}
fn change_at_random(name: &str, way: Way) {
    let (s, mut c) = (Scratch::new(name), Content::new(name));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    some_files(&folder, &mut c, 25, 200_000);
    good(pack(&archive, &folder, &way.options()), "create");
    let mut want = files_in(&folder);
    let verify = |want: &Files, what: &str| {
        let a = good(open_with(&archive, ""), what);
        good(a.check(), what);
        let files: Vec<_> = a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()).collect();
        let read = side_by_side(files.len(), |k| (files[k].1.path.clone(), good(a.whole(files[k].0), what)));
        same_files(&read.into_iter().collect(), want, what);
        a.info().comment.clone()
    };
    verify(&want, "fresh");
    for round in 0..or_long(6, 30) {
        let (what, mut u) = (format!("round {round}"), UpdateRequest::default());
        let some = |c: &mut Content, want: &Files| want.keys().nth(c.rng.below(want.len())).cloned().unwrap();
        for k in 0..c.rng.below(4) {
            let name = if !want.is_empty() && c.rng.one_in(3) {
                some(&mut c, &want)
            } else {
                format!("new/{}.bin", c.rng.below(12))
            };
            let size = c.rng.below(100_000);
            let mut data = c.any(size);
            if !want.is_empty() && c.rng.one_in(3) {
                data.extend_from_slice(&want[&some(&mut c, &want)]);
            }
            let file = s.join(format!("add{round}_{k}"));
            save(&file, &data);
            if u.add.iter().all(|i| i.archive_path != name) {
                u.add.push(input(file, &name));
                want.insert(name, data);
            }
        }
        if !want.is_empty() && c.rng.one_in(2) {
            let gone = some(&mut c, &want);
            if u.add.iter().all(|i| i.archive_path != gone) {
                want.remove(&gone);
                u.remove.push(gone);
            }
        }
        if round == 3 {
            u.remove.push("docs".into());
            want.retain(|name, _| !name.starts_with("docs/") || u.add.iter().any(|i| i.archive_path == *name));
        }
        if c.rng.one_in(4) {
            u.comment = Some(format!("note {round}"));
        }
        good(change(&archive, &u, &way.options()), &what);
        let comment = verify(&want, &what);
        if let Some(wanted) = u.comment {
            assert_eq!(comment, wanted, "{what}");
        }
    }
}

/// Several versions of some files: some as they were, some with changes, some that are only a part of what they were or
/// a part of something larger.
fn save_versions(folder: &Path, c: &mut Content) {
    let kinds = [Kind::Program, Kind::Text, Kind::Table, Kind::Random, Kind::Dense, Kind::Mixed];
    let first: Vec<Vec<u8>> = kinds.iter().map(|k| c.make(*k, 500_000)).collect();
    let mut small: Vec<Vec<u8>> = (0..40).map(|i| c.make(kinds[i % 6], 100 + 300 * i)).collect();
    small.push(vec![0; 300_000]);
    for version in 1..=4 {
        let folder = folder.join(format!("version {version}"));
        for (i, b) in first.iter().enumerate() {
            let at = 1 + c.rng.below(b.len() - 60_000);
            let b = match version {
                2 => [&b[..at], &c.make(kinds[i], 5000), &b[at + i * 10_000..]].concat(),
                3 => b[at..].to_vec(),
                _ => b.clone(),
            };
            save(folder.join(format!("file {i}.dat")), b);
        }
        for (i, b) in small.iter().enumerate() {
            save(folder.join(format!("small/{i}.bin")), b);
        }
    }
    save(folder.join("version 3/all of them.dat"), first.concat());
}

// What groups have in common is only there once, and every file comes back, whether together with the others or not.
one_for_each! { groups_that_copy_from_others:
    groups_that_copy_from_others_1 &[(0, Fast), (1, Balanced)];
    groups_that_copy_from_others_2 &[(2, Little), (3, Much)];
    groups_that_copy_from_others_3 &[(4, Folder), (5, Maximum)];
    groups_that_copy_from_others_4 &[(6, Ultra)];
}
fn groups_that_copy_from_others(ways: &[(usize, Way)]) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("versions"), Content::new("versions"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save_versions(&folder, &mut c);
    let all = files_in(&folder);
    let first: Files =
        all.iter().filter(|(p, _)| p.starts_with("version 1")).map(|(p, b)| (p.clone(), b.clone())).collect();
    for (n, b) in &first {
        save(s.join("first").join(n), b);
    }
    for &(round, way) in ways {
        let what = format!("{way:?}");
        let password = if round % 2 == 0 { "" } else { "secret" };
        let options = CreateOptions { password: password.into(), ..way.options() };
        let once = good(pack(&archive, &s.join("first"), &options), &what).bytes_packed;
        let _small = SmallGroups::of(1 + round as u64 % 3);
        good(pack(&archive, &folder, &options), &what);
        let a = good(open_with(&archive, password), &what);
        let packed = a.info().bytes_packed;
        assert!(packed * 10 < once * 15, "{what}: {packed} bytes, and {once} for the first version alone");
        for keep in [u64::MAX, 0] {
            KEEP_AT_MOST.store(keep, Relaxed);
            let what = format!("{what}, {}", if keep == 0 { "restored again" } else { "kept" });
            good(a.check(), &what);
            let to = s.fresh();
            never_map(round % 2 != 0);
            let extracted = a.extract_all(&to);
            never_map(false);
            good(extracted, &what);
            same_files(&files_in(&to), &all, &what);
            remove_all(&to).unwrap();
            for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()) {
                if quick() && !c.rng.one_in(if e.size > 100_000 { 2 } else { 12 }) {
                    continue;
                }
                let want = &all[&e.path];
                assert!(good(a.whole(i), &what) == *want, "{what}: {} differs", e.path);
                let n = c.rng.below(want.len() + 1);
                assert!(good(a.read(i as u32, n as u64), &what) == want[..n], "{what}: {n} bytes of {}", e.path);
            }
        }
        KEEP_AT_MOST.store(u64::MAX, Relaxed);
    }
}
/// Lists of keys look random, and no sample shows that the same ones come again all over them. They must not keep what is random
/// indeed from going out as it is.
#[test]
fn lists_of_keys() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("keys"), Content::new("keys"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let random = c.make(Kind::Random, 5 << 20);
    save(folder.join("random.bin"), &random);
    for (width, numbered) in [(16, false), (32, false), (24, true)] {
        let values = c.make(Kind::Random, 16384 * width);
        let mut list = Vec::new();
        for i in 0..200_000u32 {
            let at = c.rng.below(16384) * width;
            list.extend_from_slice(&values[at..at + width]);
            if numbered {
                list.extend_from_slice(&i.to_le_bytes());
            }
        }
        save(folder.join("list.bin"), &list);
        for way in [Balanced, Little, Much, Maximum] {
            let what = format!("{way:?}, {width} bytes{}", if numbered { " and a number" } else { "" });
            let packed = good(pack(&archive, &folder, &way.options()), &what).bytes_packed as usize;
            assert!(packed > random.len(), "{what}");
            // the values themselves, and three bytes for each time that one comes
            let most = values.len() + 200_000 * if numbered { 6 } else { 3 };
            assert!(packed - random.len() < most, "{what}: {} bytes for {}", packed - random.len(), list.len());
            let a = good(open_with(&archive, ""), &what);
            good(a.check(), &what);
            assert!(good(a.whole(0), &what) == list && good(a.whole(1), &what) == random, "{what}");
        }
        if !numbered {
            let _small = SmallGroups::of(2);
            for way in [Little, Folder, Maximum] {
                round_trip(&s, &folder, &way.options(), &format!("{way:?}, {width} bytes, small groups"));
            }
        }
    }
}
/// Somebody's way as a GPS receiver writes it down: time, position, height. Rows of 28 bytes.
fn track(rng: &mut Rng, rows: usize) -> Vec<u8> {
    let (mut b, mut now) = (Vec::new(), [1_700_000_000_000i64, 481_000_000, 115_000_000, 5200]);
    for _ in 0..rows {
        for (x, (least, most)) in now.iter_mut().zip([(995, 11), (-300, 601), (-300, 601), (-3, 7)]) {
            *x += least + rng.below(most) as i64;
        }
        b.extend(now[0].to_le_bytes());
        b.extend((now[1] as f64 / 1e7).to_le_bytes());
        b.extend((now[2] as f64 / 1e7).to_le_bytes());
        b.extend((now[3] as f32 / 10.0).to_le_bytes());
    }
    b
}
/// Tables of numbers go out column by column, wherever they lie: that is far less than LZ makes of them.
#[test]
fn tables_of_numbers() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("tables"), Content::new("tables"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let tables = [track(&mut c.rng, 100_000), track(&mut c.rng, 60_000)];
    let text = c.make(Kind::Text, 700_000);
    save(folder.join("track.bin"), [&b"a head"[..], &tables[0], b"and an end"].concat());
    save(folder.join("backup.tar"), [&text[..], &tables[1], &text[..300_000]].concat());
    save(folder.join("text.txt"), &text);
    for way in WAYS {
        let what = format!("{way:?}");
        let packed = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed as usize;
        // 32 bits each time by theory, and a third of the text at most
        let most = 160_000 * 5 + text.len() / 2;
        assert!(way == Store || packed < most, "{what}: {packed} bytes instead of {most}");
    }
    let _small = SmallGroups::of(1);
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}, small groups"));
    }
}
/// How many bytes of the contents went each way.
fn ways_in(archive: &Path) -> BTreeMap<String, u64> {
    let mut all = BTreeMap::new();
    let archive = Container::open(archive, "", &StopToken::default()).ok().unwrap();
    for b in archive.index.groups.iter().flat_map(|g| &g.blocks) {
        *all.entry(format!("{:?}", b.codec)).or_insert(0) += b.content();
    }
    all
}
/// In programs for ARM64 calls say whom they call, at all levels. Everything has to come back, with tables in between, and with instructions that
/// stand where none can: those are left alone, so they show what it brings.
#[test]
fn calls_in_programs_for_arm64() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("arm64"), Content::new("arm64"));
    let archive = s.join("a.furl");
    let program = c.make(Kind::Arm, 3 << 20);
    // the same, one byte farther on in the file
    let beside = [&[7][..], &program].concat();
    for way in WAYS.into_iter().filter(|way| *way != Store) {
        let mut sizes = Vec::new();
        for (name, data) in [("as it is", &program), ("beside", &beside)] {
            let folder = s.join(name);
            save(folder.join("lib.so"), data);
            sizes.push(round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}, {name}")).bytes_packed);
        }
        assert!(sizes[0] * 100 < sizes[1] * 97, "{way:?}: {sizes:?}");
    }
}
/// A megabyte or two of text goes all ways at the same time, and the shortest counts. A sample decided that before, with a bonus for LZ, and was wrong for every third small folder.
#[test]
fn little_text_goes_all_ways() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("little-text"), Content::new("little-text"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    // Words of random letters that come again far away: LZ sees all of them, and a block that foretells what comes next only its own. Such text takes long, so there are several blocks, with
    // copies between them that are for nothing in the end.
    let words: Vec<String> = (0..20_000)
        .map(|_| (0..24).map(|_| (b'a' + c.rng.below(26) as u8) as char).collect::<String>() + " ")
        .collect();
    let mut far = String::new();
    for _ in 0..1_900_000 / 25 / 116 {
        (0..100).for_each(|_| far.push_str(c.rng.pick(&words)));
        let from = c.rng.below(far.len() / 25 - 16) * 25;
        far.extend_from_within(from..from + 16 * 25);
    }
    // prose with a rich vocabulary, in which every word has some that often follow it
    let letter = |c: &mut Content| (b'a' + c.rng.below(26).min(c.rng.below(26)) as u8) as char;
    let words: Vec<String> =
        (0..2000).map(|_| (0..2 + c.rng.below(8)).map(|_| letter(&mut c)).collect::<String>() + " ").collect();
    let next: Vec<[usize; 3]> = words.iter().map(|_| [(); 3].map(|()| c.rng.below(words.len()))).collect();
    let (mut rich, mut word) = (String::new(), 0);
    while rich.len() < 30_000 {
        let often = 1 + c.rng.below(words.len());
        word = if c.rng.below(3) < 2 { c.rng.below(often) } else { *c.rng.pick(&next[word]) };
        rich += &words[word];
    }
    let poor = c.make(Kind::Text, 40_000);
    for (name, text, best, at_ultra) in [
        ("far", far.as_bytes(), "Lz", "Lz"),
        ("rich", rich.as_bytes(), "Lz", "Mixed"),
        ("poor", &poor, "Sorted", "Mixed"),
    ] {
        fs::remove_dir_all(&folder).ok();
        save(folder.join("text.txt"), text);
        for way in [Balanced, Little, Folder, Maximum, Ultra] {
            let what = format!("{name}, {way:?}");
            round_trip_in(&archive, &s, &folder, &way.options(), &what);
            let (all, best) = (ways_in(&archive), if way == Ultra { at_ultra } else { best });
            assert!(all.contains_key(best), "{what}: {all:?}, but {best} is shorter");
        }
    }
}
/// Text with fields in a fixed order, as in JSON: many contexts foretell that best.
fn fields(rng: &mut Rng, lines: usize) -> String {
    let mut text = String::new();
    for i in 0..lines {
        let (a, b, on) = (rng.below(100_000), rng.below(500), rng.one_in(3));
        text += &format!("{{\"id\": {i}, \"user\": \"name{b}\", \"score\": {a}, \"active\": {on}}},\n");
    }
    text
}
/// To foretell text by many contexts takes whoever unpacks it many times as long, so only Ultra does it, and makes text a good deal smaller.
#[test]
fn only_ultra_foretells() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("ultra"), Content::new("ultra"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("all.json"), fields(&mut c.rng, 30_000));
    save(folder.join("program.dll"), c.code(1_500_000));
    let mut sizes = BTreeMap::new();
    for way in WAYS {
        let packed = round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}")).bytes_packed;
        sizes.insert(format!("{way:?}"), packed);
        for codec in ["Mixed", "Foretold"] {
            assert_eq!(ways_in(&archive).contains_key(codec), way == Ultra, "{way:?}: {:?}", ways_in(&archive));
        }
        assert_eq!(good(open_with(&archive, ""), "open").info().level, way.level());
    }
    assert!(sizes["Ultra"] < sizes["Maximum"], "{sizes:?}");
}
/// Programs go one of two ways at the highest level, block by block, and blocks of LZ may copy from those that are foretold. All of an archive has to come out,
/// and also one file whose block needs another one.
#[test]
fn copies_of_what_is_foretold() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("foretold"), Content::new("foretold"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    // the second one has short stretches of the first one, in an order of its own
    let first = c.code(5 << 20);
    let mut second = Vec::new();
    while second.len() < 5 << 20 {
        let n = 60 + c.rng.below(300);
        let from = c.rng.below(first.len() - n);
        second.extend_from_slice(&first[from..from + n]);
    }
    save(folder.join("a.bin"), &first);
    save(folder.join("b.bin"), &second);
    round_trip_in(&archive, &s, &folder, &Ultra.options(), "programs");
    let went = ways_in(&archive);
    let much = |codec: &str| went.get(codec).is_some_and(|n| *n > 1 << 20);
    assert!(much("Foretold") && much("Lz"), "{went:?}");
    let a = good(open_with(&archive, ""), "open");
    for (name, content) in [("a.bin", &first), ("b.bin", &second)] {
        let which = a.entries().iter().position(|e| e.path == name).unwrap() as u32;
        let to = s.fresh();
        good(a.extract(&[which], &to, &ExtractOptions::default(), NO_PROGRESS, &never()), name);
        assert!(load(to.join(name)) == *content, "{name} by itself");
    }
}
/// Rows of a table that come again, or other versions of it: no sample shows that, but LZ finds it where it sees everything. A block that sees only itself is
/// packed both ways if that is open.
#[test]
fn tables_that_come_again() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("tables-again"), Content::new("tables-again"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let mut again = |count: usize, longest: usize| {
        let (rows, mut b) = (track(&mut c.rng, count), Vec::new());
        while b.len() < 2_800_000 {
            let n = 1 + c.rng.below(longest);
            b.extend_from_slice(&rows[c.rng.below(count - n) * 28..][..n * 28]);
        }
        b
    };
    // At -1 the first one has nothing but tables, and some blocks of the second one are better off with LZ. Everybody else gets by with half of that.
    for (name, content, fast, others) in [("many", again(12_000, 12), 180, 90), ("few", again(9000, 60), 145, 85)] {
        save(folder.join("table.bin"), &content);
        for way in WAYS {
            let what = format!("{name} rows, {way:?}");
            let packed = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed as usize;
            let (left, went) = (packed * 1000 / content.len(), ways_in(&archive));
            let most = match way {
                Store => 1001,
                Fast => fast,
                _ => others,
            };
            assert!(left <= most, "{what}: {left} thousandths instead of {most}, {went:?}");
            assert_eq!(went.contains_key("Columns"), way == Fast, "{what}: {went:?}");
        }
    }
}
/// Two versions of a table share a block at the quickest level even if other files lie between them. Each by itself is best off column by column, but matches have the second one for
/// nearly nothing.
#[test]
fn twins_of_a_table() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("twins"), Content::new("twins"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    // a number that seldom changes, two bytes of noise, and what is always the same
    let (mut first, mut n) = (Vec::new(), 5000u32);
    for _ in 0..9000 {
        n += u32::from(c.rng.one_in(8));
        first.extend(n.to_le_bytes());
        first.extend((c.rng.number() as u16).to_le_bytes());
        first.extend([1, 0, 0, 0, 2, 0, 0, 0, 7, 0]);
    }
    let mut second = first.clone();
    for _ in 0..20 {
        let at = c.rng.below(9000) * 16;
        second[at] ^= 1 + c.rng.below(255) as u8;
    }
    let size = |what: &str, went: &str| {
        let packed = round_trip_in(&archive, &s, &folder, &Fast.options(), what).bytes_packed;
        assert!(ways_in(&archive).contains_key(went), "{what}: {:?}", ways_in(&archive));
        packed
    };
    save(folder.join("a.dat"), &first);
    let one = size("one", "Columns");
    save(folder.join("b.dat"), c.make(Kind::Text, 60_000));
    let with_text = size("one and a text", "Columns");
    save(folder.join("c.dat"), &second);
    let both = size("both and a text", "Quick");
    assert!((both - with_text) * 2 < one, "{one} bytes for one, {} more for the other", both - with_text);
}
/// Small folders have nothing far away that would speak for matches: at the highest level, text with a structure is foretold there as well.
#[test]
fn ultra_for_a_small_folder() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("small-ultra"), Content::new("small-ultra"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let letters =
        |rng: &mut Rng| (0..3 + rng.below(8)).map(|_| char::from(b'a' + rng.below(26) as u8)).collect::<String>();
    let words: Vec<String> = (0..900).map(|_| letters(&mut c.rng)).collect();
    // the first ones come most often
    let mut some = |n: usize| {
        let one = |_| &words[c.rng.below(900) * c.rng.below(900) / 900][..];
        (0..n).map(one).collect::<Vec<_>>().join(" ")
    };
    for i in 0..6 {
        let mut page = String::from("<!DOCTYPE html>\n<html lang=\"en\">\n<body>\n<table>\n");
        for k in 0..700 {
            let (class, name, more) = (some(1), some(1), some(3));
            page += &format!(
                "  <tr class=\"{class}\" id=\"n{k}\">\n    <td><a href=\"{name}.html#{class}\">{name}</a></td>\n"
            );
            page += &format!("    <td class=\"size\">{}</td>\n    <td>{more}</td>\n  </tr>\n", k * 37 % 1000);
        }
        save(folder.join(format!("{i}.html")), page + "</table>\n</body>\n</html>\n");
    }
    let mut sizes = Vec::new();
    for way in [Maximum, Ultra] {
        sizes.push(round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}")).bytes_packed);
    }
    let ways = ways_in(&archive);
    let is_foretold = ways.contains_key("Mixed") || ways.contains_key("Foretold");
    assert!(is_foretold && sizes[1] * 100 < sizes[0] * 80, "{sizes:?}, {ways:?}");
}
/// The models of photos see nothing of what lies outside, and no other lane sees a photo. What a picture has in common with another one
/// must not be stored twice for that.
#[test]
fn variants_of_a_photo() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("variants"), Content::new("variants"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    // the smaller ones are the upper part of the first one
    let picture = |height| {
        let shape = vec![(1, 1)];
        let camera = Camera {
            width: 640,
            height,
            shape,
            detail: 40,
            restart: 0,
            progressive: false,
            together: true,
            usual: true,
            ones: true,
            pattern: 0,
        };
        camera.shoot(&mut Rng::from(5))
    };
    let [first, second, third] = [900, 700, 500].map(picture);
    let middle = &second[second.len() / 2..][..2000];
    assert!(first.windows(2000).any(|x| x == middle), "they have nothing in common");
    save(folder.join("a.jpg"), &first);
    save(folder.join("other.jpg"), photo(&mut c.rng));
    let before = good(pack(&archive, &folder, &Maximum.options()), "one of them").bytes_packed as usize;
    save(folder.join("b.jpg"), &second);
    save(folder.join("c.jpg"), &third);
    let all = good(pack(&archive, &folder, &Maximum.options()), "all of them").bytes_packed as usize;
    let (more, size) = (all.saturating_sub(before), second.len() + third.len());
    assert!(more < size / 20, "{size} bytes that are there already take {more}");
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// Pictures of a screen, as they stand in documents. Where it shows a pattern, the packed bytes come again and again, and the search for repeats needs less for them than models do that look at every block: an old
/// Word file full of them came out a tenth larger at Maximum than at Balanced. Photos have nothing of that and stay with the models.
#[test]
fn pictures_of_a_screen() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("screen"), Content::new("screen"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let mut picture = |pattern| {
        // what comes again in a row is too short to be taken out of the group as a copy, or nobody would ask for photos
        let (width, height, shape) = (120, 4800, vec![(1, 1)]);
        let (progressive, together, usual, ones) = (false, true, true, true);
        let camera =
            Camera { width, height, shape, detail: 40, restart: 0, progressive, together, usual, ones, pattern };
        camera.shoot(&mut c.rng)
    };
    let (screen, photo) = (picture(5), picture(0));
    save(folder.join("screen.jpg"), &screen);
    // as in a document, where they lie one behind the other
    save(folder.join("both.doc"), [&vec![7; 5000][..], &photo, &[1, 2, 3], &picture(3), &[9; 700]].concat());
    let mut sizes = BTreeMap::new();
    for way in WAYS {
        let packed = round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}")).bytes_packed;
        sizes.insert(format!("{way:?}"), packed);
        let of_photos = ways_in(&archive).get("Photos").copied().unwrap_or(0);
        let right = if way.level() >= Level::Maximum { photo.len() as u64 / 2..=photo.len() as u64 } else { 0..=0 };
        assert!(right.contains(&of_photos), "{way:?}: {of_photos} bytes went the way of photos, of {}", photo.len());
    }
    assert!(sizes["Maximum"] < sizes["Balanced"], "{sizes:?}");
}

/// Pictures out of a film, as projects for cutting it have them: hardly any of them repeats itself, but they repeat each other, in stretches too short to be copies. Models see nothing of that.
#[test]
fn pictures_like_each_other() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("film"), Content::new("film"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    const ROWS: usize = 120;
    // with a mark behind every row, which so can be moved
    let mut rows = |pattern| -> (Vec<u8>, Vec<Vec<u8>>) {
        let (width, height, shape) = (120, 8 * ROWS, vec![(1, 1)]);
        let (progressive, together, usual, ones) = (false, true, true, true);
        let camera =
            Camera { width, height, shape, detail: 40, restart: 15, progressive, together, usual, ones, pattern };
        let picture = camera.shoot(&mut c.rng);
        let scan = picture.windows(2).rposition(|x| x == [0xff, 0xda]).unwrap() + 2;
        let begin = scan + usize::from(u16::from_be_bytes([picture[scan], picture[scan + 1]]));
        let (mut rows, mut row) = (vec![vec![]], begin);
        while picture[row..] != [0xff, 0xd9] {
            match (picture[row], picture[row + 1]) {
                (0xff, 0xd0..=0xd7) => {
                    rows.push(vec![]);
                    row += 1;
                }
                (x, _) => rows.last_mut().unwrap().push(x),
            }
            row += 1;
        }
        assert_eq!(rows.len(), ROWS);
        (picture[..begin].to_vec(), rows)
    };
    let ((head, photo), (_, screen)) = (rows(0), rows(5));
    let mut film = Vec::new();
    for _ in 0..12 {
        film.extend(&head);
        for i in 0..ROWS {
            // a few of them are as on a screen, or nobody would look at the picture for repeats
            let from = if c.rng.one_in(4) { &screen } else { &photo };
            film.extend(&from[c.rng.below(ROWS)]);
            film.extend([0xff, if i + 1 == ROWS { 0xd9 } else { 0xd0 + i as u8 % 8 }]);
        }
        film.extend([1, 2, 3]);
    }
    save(folder.join("film.project"), &film);
    round_trip_in(&archive, &s, &folder, &Way::Maximum.options(), "a film");
    let ways = ways_in(&archive);
    assert!(!ways.contains_key("Photos"), "{ways:?}, of {} bytes", film.len());
}
/// Programs that record into a pipe do not know how long that is going to take, so the head says that the sound never ends. In an archive or the image of a disc
/// photos may come behind it. Up to 1.5.5 nobody could have opened such an archive of the highest level again, and Furl refused to make it.
#[test]
fn photos_behind_an_endless_sound() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("endless"), Content::new("endless"));
    let folder = s.join("in");
    let mut sound =
        b"RIFF\xff\xff\xff\xffWAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data\xff\xff\xff\xff"
            .to_vec();
    for i in 0..60_000 {
        let wave = |pitch: i32| ((i * pitch % 4096 - 2048).abs() - 1024) * 9;
        let noise = c.rng.below(32) as i32;
        [wave(37) + noise, wave(53) - noise].iter().for_each(|x| sound.extend((*x as i16).to_le_bytes()));
    }
    let camera = Camera { width: 320, height: 200, restart: 0, progressive: false, ..Camera::any(&mut c.rng) };
    let photos = [camera.shoot(&mut c.rng), camera.shoot(&mut c.rng)];
    let text = c.make(Kind::Text, 90_000);
    save(folder.join("disc.iso"), [&sound[..], &photos[0], &text, &sound, &[0; 700], &photos[1], &photos[0]].concat());
    save(folder.join("sound.wav"), &sound);
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// Programs that record sound contain a WAV header, often with an unlimited length. Up to 1.6.1 Maximum and Ultra packed everything after it as sound, at 3x the size.
#[test]
fn wav_headers_in_programs() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("headers"), Content::new("headers"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let program = c.make(Kind::Arm, 3 << 20);
    let (before, behind) = program.split_at(400_000);
    let mut sizes: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    for (name, size) in [("no length", 0), ("unlimited", u32::MAX), ("1 MB", 1 << 20)] {
        let size = size.to_le_bytes();
        let format = b"WAVEfmt \x10\0\0\0\x01\0\x02\0\x44\xac\0\0\x10\xb1\x02\0\x04\0\x10\0data";
        let head = [&b"RIFF"[..], &size, format, &size].concat();
        save(folder.join("program"), [before, &head, behind].concat());
        for way in WAYS.into_iter().filter(|way| *way != Store) {
            let what = format!("{name}, {way:?}");
            let packed = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed;
            sizes.entry(format!("{way:?}")).or_default().push(packed);
        }
    }
    for (way, sizes) in &sizes {
        assert!(sizes.iter().all(|x| *x < sizes[0] + sizes[0] / 10), "{way}: {sizes:?}");
    }
}
/// Two channels with 16 bits each, and no header.
fn stereo(c: &mut Content, size: usize) -> Vec<u8> {
    let mut sound = Vec::with_capacity(size);
    for i in 0..(size / 4) as i32 {
        let wave = |pitch: i32| (i * pitch % 32_768 - 16_384).abs() / 2 - 4096;
        let noise = c.rng.below(32) as i32;
        [wave(97) + noise, wave(131) - noise].iter().for_each(|x| sound.extend((*x as i16).to_le_bytes()));
    }
    sound
}
/// The same recording in the files of different programs, also inside of a TAR file. Up to 1.7.0 Furl only read the headers of WAV and AIFF files, and other sounds became up to 20% larger.
#[test]
fn sounds_of_any_program() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("containers"), Content::new("containers"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let sound = stereo(&mut c, 600_000);
    let size = sound.len() as u32;
    let format = [1u16, 2, 0xac44, 0, 0, 0, 4, 16].map(u16::to_le_bytes).concat();
    let wav = [b"RIFF", &(size + 36).to_le_bytes()[..], b"WAVEfmt \x10\0\0\0", &format, b"data", &size.to_le_bytes()]
        .concat();
    let desc = [2u32, 4, 1, 2, 16].map(u32::to_be_bytes).concat();
    let edits = [&(u64::from(size) + 4).to_be_bytes()[..], &[0; 4]].concat();
    let caf = [b"caff\0\x01\0\0desc\0\0\0\0\0\0\0\x20", &44_100f64.to_be_bytes()[..], b"lpcm", &desc, b"data", &edits]
        .concat();
    let au = [0x2e73_6e64, 24, size, 3, 44_100, 2].map(u32::to_le_bytes).concat();
    let long = |name: &[u8; 4], n: u32| [&name[..], &[0; 12], &u64::from(n + 24).to_le_bytes()].concat();
    let riff = b"riff\x2e\x91\xcf\x11\xa5\xd6\x28\xdb\x04\xc1\0\0\0\0\0\0\0\0\0\0wave\0\0\0\0\0\0\0\0\0\0\0\0";
    let w64 = [&riff[..], &long(b"fmt ", 16), &format, &long(b"data", size)].concat();
    let files = [("a.wav", wav), ("a.caf", caf), ("a.au", au), ("a.w64", w64)]
        .map(|(n, head)| (n, [&head[..], &sound].concat()));
    for way in [Fast, Balanced, Little, Maximum, Ultra] {
        let packed = |name: &str, content: &[u8]| {
            save(folder.join("sound"), content);
            let what = format!("{name}, {way:?}");
            let packed = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed;
            assert_eq!(ways_in(&archive).get("Samples"), Some(&u64::from(size)), "{what}");
            packed
        };
        let wav = packed("a.wav", &files[0].1);
        for (name, content) in &files[1..] {
            let alone = packed(name, content);
            let tar = handmade::tar(&[handmade::entry("text", [b'x'; 3000]), handmade::entry(name, content)]);
            let tar = packed(&format!("{name} in a TAR file"), &tar);
            assert!(alone.max(tar) < wav + 1000, "{name}, {way:?}: {alone} and {tar} instead of {wav}");
        }
    }
}
/// A file with sound in the middle and other data around it: the sample from the middle promises too much. Up to 1.6.1 such a file could be 2x as large at Maximum as at
/// Balanced.
#[test]
fn sound_in_the_middle() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("middle"), Content::new("middle"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for size in [320 << 10, 420 << 10] {
        let rest = ((640 << 10) - size) / 2;
        save(folder.join("program"), [c.make(Kind::Arm, rest), stereo(&mut c, size), c.make(Kind::Arm, rest)].concat());
        let mut sizes = BTreeMap::new();
        for way in [Fast, Balanced, Little, Maximum, Ultra] {
            let what = format!("{size} bytes, {way:?}");
            sizes.insert(format!("{way:?}"), round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed);
        }
        eprintln!("{size}: {sizes:?}");
        let most = sizes["Little"] * 11 / 10;
        assert!(sizes["Maximum"] < most && sizes["Ultra"] < most, "{size}: {sizes:?}");
    }
}
/// If there is little data, a file with two kinds of data gets the best method for each half. It should be no larger than two files with one half each.
#[test]
fn halves_of_a_file() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("halves"), Content::new("halves"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let halves = [c.make(Kind::Arm, 512 << 10), stereo(&mut c, 512 << 10)];
    for way in [Balanced, Maximum, Ultra] {
        let packed = |content: &[u8], what: &str| {
            save(folder.join("file"), content);
            round_trip_in(&archive, &s, &folder, &way.options(), &format!("{what}, {way:?}")).bytes_packed
        };
        let apart = packed(&halves[0], "program") + packed(&halves[1], "sound");
        for (first, second) in [(0, 1), (1, 0)] {
            let both = packed(&[&halves[first][..], &halves[second]].concat(), "both");
            let went = ways_in(&archive);
            assert!(both < apart + apart / 50, "{way:?}: {both} instead of {apart}, {went:?}");
            assert_eq!(went.get("Samples"), Some(&(512 << 10)), "{way:?}: {went:?}");
        }
    }
}
/// With little in all, Balanced also tries every packer that a stream could come from, and not only a few of them, and the lines of pictures lose their filters.
#[test]
fn a_few_packed_files_at_balanced() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("few-packed"), Content::new("few-packed"));
    let archive = s.join("a.furl");
    // Nothing comes again in the beginning, so all packers do the same there. The one that made this stream is not among the most likely.
    let bytes = [c.make(Kind::Random, 3000), c.make(Kind::Code, 300_000)].concat();
    let mut files: Vec<(String, Vec<u8>)> = [17, 33, 60]
        .map(|manner| {
            let stream = Packer::usual(manner).pack(&bytes, &mut c.rng);
            (format!("{manner}.gz"), Wrap::Gzip.around(&stream, &bytes, &mut c.rng))
        })
        .into();
    // tiles, which look different every time that their lines have other filters
    let (tile, mut filters) = (c.make(Kind::Random, 32 * 128), Rng::from(4));
    let mut dots = |y: usize, x: usize| tile[y % 32 * 128 + x % 128];
    let drawing = Drawing::new((300, 400, 8, 6), &mut dots, &mut |_| 1 + filters.below(4) as u8);
    let stream = Packer::usual(2).pack(&drawing.content, &mut c.rng);
    files.push(("tiles.png".into(), drawing.file(&stream, &mut c.rng)));
    for (name, file) in files {
        let folder = s.fresh();
        save(folder.join(&name), &file);
        let [balanced, maximum] = [Balanced, Maximum]
            .map(|way| round_trip_in(&archive, &s, &folder, &way.options(), &format!("{name}, {way:?}")).bytes_packed);
        assert!(balanced * 10 < maximum * 11, "{name}: {balanced} and {maximum}");
    }
}
/// Furl replaces frequent words in text by shorter ones. In a table of numbers with a few words that only cuts the repeats short. So little text also goes the other way, and if that is shorter, nobody needs the list of words.
#[test]
fn numbers_with_a_few_words() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("numbers"), Content::new("numbers"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let mut line =
        || format!("np.float32,0x{:x},0x{:x},{}\n", c.rng.number() as u32, c.rng.number() as u32, c.rng.below(5));
    let table: String = (0..15_000).map(|_| line()).collect();
    save(folder.join("table.csv"), &table);
    for (way, effort) in [(Balanced, lz::Effort::Normal), (Maximum, lz::Effort::Thorough)] {
        let packed = round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}")).bytes_packed as usize;
        let mut out = vec![0; lz::bound(table.len())];
        let text = [table.as_bytes(), &[0; SLACK]].concat();
        let (of, mut space) = (lz::Contents::Text, lz::Workspace::default());
        let alone = unsafe { lz::encode(text.as_ptr(), 0, table.len(), of, &[], effort, out.as_mut_ptr(), &mut space) };
        assert!(packed < alone + 500, "{way:?}: {packed} and not {alone}, {:?}", ways_in(&archive));
        assert!(!ways_in(&archive).contains_key("Dictionary"), "{way:?}: {:?}", ways_in(&archive));
    }
}
/// Up to 8 MB in all, Balanced takes a little more time and finds repeats that are far apart. From there on it is the usual way.
#[test]
fn a_few_megabytes_at_balanced() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("few"), Content::new("few"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let first = c.make(Kind::Arm, 1 << 20);
    let mut all = first.clone();
    all.extend(c.make(Kind::Random, 1 << 20));
    while all.len() < 3 << 20 {
        let (n, from) = (20 + c.rng.below(100), c.rng.below(first.len() - 120));
        all.extend_from_slice(&first[from..from + n]);
    }
    save(folder.join("program"), &all);
    let mut packed = |limit: u64| {
        let options = Balanced.options();
        PATIENCE.few.store(limit, Relaxed);
        round_trip_in(&archive, &s, &folder, &options, &format!("{limit}")).bytes_packed
    };
    let [none, too_low, enough] = [0, all.len() as u64 - 1, all.len() as u64].map(&mut packed);
    assert!(too_low.abs_diff(none) < 100 && enough < none - none / 20, "{none}, {too_low}, {enough}");
    Balanced.options();
}
/// Two previews in every file, each behind the same words, which all files have. The second one repeats the words of another file and the preview of its own,
/// and what is copied has to come from the right one.
#[test]
fn photos_with_previews() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("previews"), Content::new("previews"));
    let folder = s.join("in");
    let words = c.make(Kind::Random, 526);
    for i in 0..6 {
        let camera = Camera {
            width: 160,
            height: 120,
            shape: vec![(1, 1)],
            detail: 30,
            restart: 0,
            progressive: false,
            together: true,
            usual: true,
            ones: true,
            pattern: 0,
        };
        let (preview, large) = (camera.shoot(&mut c.rng), Camera::any(&mut c.rng).shoot(&mut c.rng));
        save(folder.join(format!("{i}.jpg")), with_previews(&large, &words, &preview));
    }
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// Folders as people have them, where the same files lie in several places, each time with other neighbours: in copies, backups, images of discs. Furl 1.5.0
/// packed one in eight of these at the highest level so that nobody could open the archive again.
#[test]
fn files_in_several_places() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("places"), Content::new("places"));
    for round in 0..or_long(80, 4000) {
        let folder = s.fresh();
        a_folder(&mut c).iter().for_each(|(name, data)| save(folder.join(name), data));
        // photos are for the highest level alone; and sometimes there are several groups
        let way = if round % 4 == 3 { *c.rng.pick(&WAYS) } else { [Maximum, Ultra][round / 2 % 2] };
        let _small = (round % 8 == 0).then(|| SmallGroups::of(1));
        round_trip(&s, &folder, &way.options(), &format!("folder {round}, {way:?}"));
        remove_all(&folder).unwrap();
    }
}
/// If the first files of a group have too much content, it takes fewer of them. Files below a megabyte are never cut, so half of
/// these two is both of them once more.
#[test]
fn small_files_with_much_in_them() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, mut c) = (Scratch::new("much"), Content::new("much"));
    let folder = s.join("in");
    for (name, size) in [("a.gz", 900_000), ("b.gz", 2_700_000)] {
        let text = c.make(Kind::Text, size);
        save(folder.join(name), Wrap::Gzip.around(&Packer::usual(0).pack(&text, &mut c.rng), &text, &mut c.rng));
    }
    for way in [Balanced, Little, Folder, Maximum] {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// A block of DEFLATE may have more content than Furl opens at once. What comes behind it copies from its end and has to find that there.
#[test]
fn blocks_with_too_much_in_them() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("too-much"), Content::new("too-much"));
    let folder = s.join("in");
    let all = [vec![b'a'; 18_000_000], c.make(Kind::Text, 3_000_000)].concat();
    let packer = Packer { block: 72_000, kinds: &[1], ..Packer::usual(0) };
    save(folder.join("a.gz"), Wrap::Gzip.around(&packer.pack(&all, &mut c.rng), &all, &mut c.rng));
    for way in [Balanced, Little, Folder, Maximum] {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// PostgreSQL cuts a packed table into parts of 4 KB, with the size of each in front of it. Furl 1.7.0 read these sizes as a part of the stream and made archives that were up to 13% larger than the
/// backup. The same goes for streams that get damaged in other ways: whether they are opened or not, the archive must not get larger than the file. But long notes and a wrong checksum alone are no
/// reason to leave a stream closed.
#[test]
fn streams_with_something_in_between() {
    let _alone = alone();
    let (s, mut c, mut rng) = (Scratch::new("between"), Content::new("between"), Rng::new("between"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let text = c.make(Kind::Text, 3 << 20);
    let mut packed_text = |text: &[u8]| Wrap::Zlib.around(&Packer::usual(5).pack(text, &mut c.rng), text, &mut c.rng);
    let whole = packed_text(&text);
    // a table whose rows have nearly everything in common, as in a real backup: 16 times as large as what is left of it
    let names = ["libpq5", "postgresql-13", "postgresql-client-9.6", "libecpg-dev", "postgresql-doc-11", "pgbouncer"];
    let table: String = (0..12_000)
        .map(|i| {
            let (name, size) = (names[rng.below(6)], rng.below(1_000_000));
            let version = format!("{}.{}", 9 + rng.below(5), rng.below(30));
            let place = format!("pool/main/p/{name}/{name}_{version}_amd64.deb");
            format!(
                "{i}\t2021-05-24 22:18:02.258383\t{{\"Url\": \"https://www.postgresql.org/\", \"Repo\": \"sid-pgdg-testing\", \"Package\": \"{name}\", \"Version\": \"{version}\", \"Filename\": \"{place}\", \"Size\": \"{size}\"}}\n"
            )
        })
        .collect();
    let table = packed_text(table.as_bytes());
    // so short that it gets to its end in spite of the mistakes
    let little = packed_text(&text[..60_000]);
    let in_parts = |stream: &[u8]| {
        let part = |x: &[u8]| [&[0][..], &(x.len() as u32).to_le_bytes(), x].concat();
        [b"PGDMP".to_vec(), stream.chunks(4096).flat_map(part).collect()].concat()
    };
    // An odd packer takes long notes as well, but here the content is all right, and it is worth it to open the stream although its checksum is wrong.
    let packer = Packer { surprise: Some(10), ..Packer::usual(5) };
    let part = &text[..1 << 20];
    let mut odd = Wrap::Zlib.around(&packer.pack(part, &mut c.rng), part, &mut c.rng);
    *odd.last_mut().unwrap() ^= 1;
    let mut turned = whole.clone();
    turned[whole.len() / 3] ^= 4;
    let mut check = whole.clone();
    *check.last_mut().unwrap() ^= 1;
    for way in WAYS {
        let packed = |name: &str, content: &[u8]| {
            save(folder.join("file"), content);
            let what = format!("{name}, {way:?}");
            let packed = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed as usize;
            eprintln!("{what}: {packed} of {}", content.len());
            assert!(packed <= content.len() + 1000, "{what}: {packed} of {}", content.len());
            packed
        };
        packed("backup", &in_parts(&whole));
        packed("small backup", &in_parts(&little));
        packed("backup of a table", &in_parts(&table));
        packed("wrong bit", &turned);
        let odd_one = packed("odd packer", &odd);
        let (right, wrong) = (packed("whole", &whole), packed("wrong checksum", &check));
        assert!(right.abs_diff(wrong) < 1000, "{way:?}: {right} and {wrong}");
        if way.level() >= Level::Balanced {
            assert!(right < whole.len() * 9 / 10, "{way:?}: {right} of {}", whole.len());
            assert!(odd_one < odd.len() * 9 / 10, "{way:?}: {odd_one} of {}", odd.len());
        }
    }
}
/// Whoever takes the time for the highest level never gets a larger archive for it. In a sample of this text nobody sees that every line comes again, four megabytes farther on, with another word in it. Sorting does see that.
#[test]
fn ultra_is_never_larger_than_maximum() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("never-larger"), Content::new("never-larger"));
    let folder = s.join("in");
    let text = c.make(Kind::Text, 4 << 20);
    let mut again = Vec::with_capacity(text.len() + (1 << 20));
    for line in text.split_inclusive(|b| *b == b'\n') {
        let mut words: Vec<&[u8]> = line.split(|b| *b == b' ').collect();
        let (which, other) = (c.rng.below(words.len()), format!("w{}", c.rng.below(5000)));
        if which + 1 < words.len() {
            words[which] = other.as_bytes(); // not the last one, which has the end of the line
        }
        again.extend(words.join(&b' '));
    }
    save(folder.join("one.txt"), text);
    save(folder.join("two.txt"), again);
    let sizes = [Maximum, Ultra].map(|way| {
        let (archive, seen) = (s.join(format!("{way:?}.furl")), Mutex::new((0, 0)));
        let watch = |p: &Progress| *seen.lock().unwrap() = (p.bytes_done, p.bytes_total);
        good(create(&archive, &inputs_in(&folder), &way.options(), Some(&watch), &never()), "create");
        let (done, total) = *seen.lock().unwrap();
        assert!(done == total && total != 0, "{done} of {total} bytes are done in the end, {way:?}");
        let to = s.fresh();
        good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
        assert!(files_in(&to) == files_in(&folder), "{way:?}");
        fs::metadata(&archive).unwrap().len()
    });
    // the time of creation is in the packed index, and that takes some bytes more or less
    assert!(sizes[1] <= sizes[0] + 16, "Maximum makes {} bytes of it, and Ultra {}", sizes[0], sizes[1]);
}
// Whatever a released version of Furl has made can be opened for ever, changed and unpacked. Checksums tell whether it is all right. See
// `released/make.py` for what is in there. A quarter of them each.
one_for_each! { released_archives:
    released_archives_1 0;
    released_archives_2 1;
    released_archives_3 2;
    released_archives_4 3;
}
fn released_archives(part: usize) {
    let _alone = alone();
    let s = Scratch::new("released");
    let all = fs::read_dir("tests/released").unwrap().map(|e| e.unwrap().path());
    let mut all: Vec<PathBuf> = all.filter(|path| path.extension().is_some_and(|x| x == "furl")).collect();
    all.sort();
    assert_eq!(all.len(), 46);
    for path in all.into_iter().skip(part).step_by(4) {
        let what = path.file_name().unwrap().to_string_lossy().into_owned();
        let password = if what.contains("secret") { "secret" } else { "" };
        let a = good(open_with(&path, password), &what);
        let is_latest = ["1.6", "1.7"].iter().any(|x| what.starts_with(x));
        assert_eq!(a.info().format_version == 5, is_latest, "{what}: {}", a.info().format_version);
        good(a.check(), &what);
        let versions: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
        const HOW_MANY: [(&str, usize); 8] = [
            ("versions", 4),
            ("notes", 2),
            ("mixed", 2),
            ("added", 2),
            ("taken", 3),
            ("image", 1),
            ("away", 3),
            ("marks", 2),
        ];
        let how_many = HOW_MANY.iter().find(|x| what.contains(x.0));
        assert_eq!(versions.len(), how_many.map_or(0, |x| x.1), "{what}");
        for n in &versions {
            good(good(open_version(&path, password, *n, &never()), &what).check(), &what);
        }
        // one after the other goes, and all others stay as they are
        let fewer = s.join("fewer.furl");
        save(&fewer, load(&path));
        for (i, n) in versions.iter().enumerate().take(versions.len().saturating_sub(1)) {
            let o = CreateOptions { password: password.into(), ..Balanced.options() };
            good(forget(&fewer, &[*n], &o, NO_PROGRESS, &never()), &format!("{what} without {n}"));
            assert_eq!(good(open_with(&fewer, password), &what).info().format_version, 5, "{what} without {n}");
            for n in &versions[i + 1..] {
                good(good(open_version(&fewer, password, *n, &never()), &what).check(), &what);
            }
        }
        // some of it, which takes other ways
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder() && e.size < 1 << 20) {
            assert_eq!(good(a.whole(i), &what).len() as u64, e.size, "{what}");
        }
        // old groups and new ones in one archive
        let changed = s.join("changed.furl");
        save(&changed, load(&path));
        let add = vec![input("Cargo.toml", "one more")];
        let u = UpdateRequest { add, remove: vec![a.entries()[0].path.clone()], ..Default::default() };
        good(change(&changed, &u, &CreateOptions { password: password.into(), ..Balanced.options() }), &what);
        let a = good(open_with(&changed, password), &what);
        // An older Furl has to see that it cannot read that. One that keeps versions grows in place, and it would take the new one for damage and write over it.
        assert_eq!(a.info().format_version, 5, "{what}");
        good(a.check(), &what);
        if !versions.is_empty() {
            assert_eq!(a.info().versions.len(), versions.len() + 1, "{what}");
            // the power fails when it says so, but before the new version counts
            let (before, after) = (load(&path), load(&changed));
            let early = s.join("early.furl");
            save(&early, [&after[..64], &before[64..]].concat());
            let a = good(open_with(&early, password), &what);
            assert_eq!((a.info().versions.len(), a.info().damaged), (versions.len(), false), "{what}");
            good(a.check(), &what);
        }
    }
}
/// What 1.7.1 has noted for the next version: which files these were on the disk, on Windows and on Linux with all kinds of permissions, and what was out of reach.
#[test]
fn notes_for_the_next_version() {
    for (name, password, away) in [("3-away-secret", "secret", Some(1)), ("2-linux-marks", "", None)] {
        let path = PathBuf::from(format!("tests/released/1.7.1-{name}.furl"));
        let c = Container::open(&path, password, &never()).unwrap_or_else(|_| panic!("{name} cannot be opened"));
        let mut modes = 0;
        for k in 0..c.book.as_ref().unwrap().versions.len() {
            let list = c.items_of(k).unwrap_or_else(|_| panic!("{name} has no version {k}"));
            for x in list.iter().filter(|x| !x.folder) {
                assert!(is_same_file(x.attributes, 1).is_some(), "{name}, {}: {:x}", x.path, x.attributes);
                modes += u32::from(mode_of(x.attributes).is_some());
            }
            let not_seen: Vec<&str> =
                list.iter().filter(|x| x.attributes & NOT_SEEN != 0).map(|x| x.path.as_str()).collect();
            assert_eq!(not_seen, if away == Some(k) { vec!["two"] } else { vec![] }, "{name}, {k}");
        }
        assert_eq!(modes != 0, away.is_none(), "{name}: {modes}");
    }
}
/// The examples of version 5 of the format have everything in them that it has brought.
#[test]
fn released_archives_have_all_of_version_5() {
    let mut seen = BTreeSet::new();
    for name in ["1-newest", "2-newest", "3-newest", "4-newest", "2-ways", "3-ways", "4-ways"] {
        let path = PathBuf::from(format!("tests/released/1.6.0-{name}.furl"));
        let c = Container::open(&path, "", &never()).unwrap_or_else(|_| panic!("{name} cannot be opened"));
        for g in &c.index.groups {
            assert_eq!(g.vintage, Vintage::Latest, "{name}");
            for b in &g.blocks {
                seen.insert(format!("{:?}", b.codec));
                seen.extend(b.pieces.iter().filter(|p| p.transform & TARGETS != 0).map(|_| "targets".into()));
                seen.extend(b.pieces.iter().filter(|p| p.transform & WITH_SIDE == WITH_SIDE).map(|_| "both".into()));
            }
            seen.extend(g.remakes.iter().filter_map(|x| x.picture).map(|p| format!("lines{}", p.lines.step)));
            seen.extend(g.remakes.iter().filter(|x| x.window != 0).map(|_| "parts".into()));
            let (files, notes) = (g.raw_size, g.remakes.iter().map(|x| x.notes_size).sum::<u64>());
            assert!(g.remakes.is_empty() || files + notes < g.whole(), "{name}: nothing has been opened");
        }
    }
    let all = "Quick Lz Sorted Dictionary Samples Photos Columns Mixed Foretold Weighed targets both parts \
               lines1 lines2 lines3 lines4 lines6 lines8";
    let missing: Vec<&str> = all.split(' ').filter(|x| !seen.contains(*x)).collect();
    assert!(missing.is_empty(), "{missing:?} are missing: there are {seen:?}");
}

/// The header says which Furl has written an archive, and if that keeps versions, every page does. That is for people, and for a later Furl that knows of a mistake of an earlier one. A number that is higher than the own one is no
/// reason to refuse anything, nor to leave the archive as it is.
#[test]
fn who_has_written_an_archive() {
    const PAGE: usize = 4096;
    let _alone = alone();
    let (s, own) = (Scratch::new("written-by"), env!("CARGO_PKG_VERSION"));
    let (archive, folder) = (s.join("a.furl"), s.join("in"));
    save(folder.join("one"), "one");
    for (password, versions) in [("", false), ("", true), ("secret", false), ("secret", true)] {
        let what = format!("password {password:?}, versions: {versions}");
        let options = CreateOptions { password: password.into(), ..Fast.options() };
        fs::remove_file(&archive).ok();
        let make = if versions { snapshot } else { create };
        good(make(&archive, &inputs_in(&folder), &options, NO_PROGRESS, &never()), &what);
        assert_eq!(good(open_with(&archive, password), &what).info().program, own, "{what}");
        for (program, name) in [([9, 90, 200], "200.90.9"), ([0; 3], "")] {
            let mut bytes = load(&archive);
            // in the header, and in its copy on the page that counts
            let copy = 3 * PAGE - 64;
            for header in [Some(0), versions.then_some(copy)].into_iter().flatten() {
                bytes[header + 9..header + 12].copy_from_slice(&program);
                let check = hash_leaf(&bytes[header..header + 56], 0);
                bytes[header + 56..header + 64].copy_from_slice(&check.to_le_bytes());
            }
            if versions {
                let check = hash_leaf(&bytes[2 * PAGE + 8..3 * PAGE], 0);
                bytes[2 * PAGE..2 * PAGE + 8].copy_from_slice(&check.to_le_bytes());
            }
            let other = s.join("other.furl");
            save(&other, &bytes);
            if !password.is_empty() {
                assert!(open_with(&other, password).is_err(), "{what}: nobody notices that somebody has changed that");
                continue;
            }
            let a = good(open_with(&other, password), &what);
            assert_eq!(a.info().program, name, "{what}");
            good(a.check(), &what);
            drop(a);
            let more = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
            good(change(&other, &more, &options), &what);
            let a = good(open_with(&other, password), &what);
            assert_eq!((&a.info().program[..], a.info().files), (own, 2), "{what}, changed");
            good(a.check(), &what);
        }
    }
    // those of version 4 and before do not say it
    assert_eq!(good(open_with(Path::new("tests/released/1.5.0-1.furl"), ""), "1.5.0").info().program, "");
}
/// What nobody needs any more goes, and what others copy from stays.
#[test]
fn groups_that_others_need() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, mut c) = (Scratch::new("format"), Content::new("format"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let size = || fs::metadata(&archive).unwrap().len();
    let remove = |names: &[&str]| {
        let u = UpdateRequest { remove: names.iter().map(|n| n.to_string()).collect(), ..Default::default() };
        good(change(&archive, &u, &Balanced.options()), "remove");
        good(good(open_with(&archive, ""), "open").check(), "test");
    };
    for i in 0..4 {
        save(folder.join(format!("{i}.dat")), c.make(Kind::Random, 1 << 20)); // each is a group
    }
    save(folder.join("5.dat"), load(folder.join("0.dat")));
    good(pack(&archive, &folder, &Balanced.options()), "create");
    assert!((4 << 20..4_300_000).contains(&size()), "a file that comes twice");
    // It is made right in a mapping of the file, which has to stay as long as somebody copies from it, also when the file is complete.
    // Then once more with a file that has several parts.
    let usual = part_size();
    for part in [usual, 256 << 10] {
        set_part_size(part);
        let out = s.join(format!("out {part}"));
        good(good(open_with(&archive, ""), "open").extract_all(&out), "extract");
        same_files(&files_in(&out), &files_in(&folder), &format!("extracted in parts of {part}"));
    }
    set_part_size(usual);
    // the group of the first one has to stay as long as the other one is there
    remove(&["0.dat"]);
    assert!(size() > 4 << 20, "without the first one");
    assert!(good(good(open_with(&archive, ""), "open").whole(3), "read") == load(folder.join("5.dat")));
    remove(&["5.dat"]);
    assert!(size() < 3_300_000, "what nobody needs any more is still there");
}

/// Files of a few kinds in the folder `plain`, and in the folder `in` the same once more with all kinds of files that have them inside, packed.
/// Returns how many bytes are packed and how many come out of them.
fn packed_and_plain(s: &Scratch, c: &mut Content) -> (u64, usize) {
    let (plain, folder) = (s.join("plain"), s.join("in"));
    let kinds = [Kind::Code, Kind::Text, Kind::Table, Kind::Program, Kind::Foreign, Kind::Picture];
    // Parts of this program are others with every build, and in some of them so much repeats that nobody has the patience to open what a packer makes of it. That is right, but no use here.
    let opens = |b: &Vec<u8>| (0..Wrap::ALL.len()).all(|i| Packer::usual(i).try_to_pack(b, &mut Rng::from(1)).1);
    let mut one = |k: &Kind| (0..50).map(|_| c.make(*k, 300_000)).find(opens).expect("contents that can be opened");
    let contents: Vec<Vec<u8>> = kinds.iter().map(&mut one).collect();
    for (i, b) in contents.iter().enumerate() {
        save(plain.join(format!("{i}.dat")), b);
        save(folder.join(format!("plain/{i}.dat")), b);
    }
    let mut streams = 0;
    for (i, wrap) in Wrap::ALL.into_iter().enumerate() {
        let mut file = Vec::new();
        for b in &contents {
            let stream = Packer::usual(i).pack(b, &mut c.rng);
            streams += stream.len() as u64;
            file.extend(wrap.around(&stream, b, &mut c.rng));
        }
        save(folder.join(format!("packed {i}.dat")), file);
    }
    (streams, 4 * contents.iter().map(Vec::len).sum::<usize>())
}
/// What is packed in files is opened: what lies beside it as well is only there once, and the rest is packed better.
#[test]
fn files_that_are_packed_already() {
    packed_files("packed", &[Balanced, Little]);
}
#[test]
fn files_that_are_packed_already_in_large_folders() {
    packed_files("more packed", &[Folder, Maximum]);
}
#[test]
fn files_that_are_packed_already_at_the_highest_level() {
    packed_files("most packed", &[Ultra]);
}
fn packed_files(name: &str, ways: &[Way]) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new(name), Content::new(name));
    let (plain, folder, archive) = (s.join("plain"), s.join("in"), s.join("a.furl"));
    let (streams, _) = packed_and_plain(&s, &mut c);
    let all = files_in(&folder);
    for &way in ways {
        // files are cut at whole megabytes, so there is not much choice in groups of one
        for (megabytes, password) in [(0, ""), (1, "secret"), (4, "")] {
            let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
            let what = format!("{way:?}, groups of {megabytes} MB");
            let options = CreateOptions { password: password.into(), ..way.options() };
            if megabytes != 0 {
                // Up to 8 MB never take several groups, and where groups are thorough there is less room in them for what comes out of the files.
                PATIENCE.few.store(0, Relaxed);
            }
            let least = good(pack(&archive, &plain, &options), &what).bytes_packed;
            let packed = good(pack(&archive, &folder, &options), &what).bytes_packed;
            // Balanced does not try everything to recognise a packer. One stream in some hundreds stays closed because of that, which are up to 50 KB here: there are 24 of them, and some
            // contents come from this program itself, so they are others with every build.
            let one = if way.options().level == Level::Balanced { 60_000 } else { 0 };
            // Where a small group ends is chance as well: one of the six contents, up to 110 KB, can be there a second time in the next one. That everything is opened is checked below.
            let apart = if megabytes == 0 { 0 } else { 110_000 };
            let most = least / 100 * if megabytes == 0 { 105 } else { 110 } + 9000 + one + apart;
            assert!(megabytes == 1 || packed < most, "{what}: {packed} bytes, and {least} without what is packed");
            let a = good(open_with(&archive, password), &what);
            let opened = a.info().bytes_opened;
            assert_ne!(opened, 0, "{what}");
            assert!(megabytes == 1 || opened > streams / 100 * 95, "{what}: {opened} bytes opened of {streams}");
            good(a.check(), &what);
            for keep in [u64::MAX, 0] {
                KEEP_AT_MOST.store(keep, Relaxed);
                let to = s.fresh();
                good(a.extract_all(&to), &what);
                same_files(&files_in(&to), &all, &what);
                remove_all(&to).unwrap();
                for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()) {
                    let (want, n) = (&all[&e.path], c.rng.below(e.size as usize + 1));
                    assert!(good(a.whole(i), &what) == *want, "{what}: {} differs", e.path);
                    assert!(good(a.read(i as u32, n as u64), &what) == want[..n], "{what}: {n} bytes of {}", e.path);
                }
            }
            KEEP_AT_MOST.store(u64::MAX, Relaxed);
        }
    }
}
/// The standard level opens no more than it has time for, and first what has the least content for its packed bytes.
#[test]
fn only_what_is_worth_its_time() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("worth"), Content::new("worth"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let (_, content) = packed_and_plain(&s, &mut c);
    save(folder.join("letter.mail"), Typist::of_mail().set(&c.make(Kind::Random, 20_000)));
    let options = Much.options();
    let mut before = 0;
    for part in [0, content / 5, content / 2, content] {
        PATIENCE.content.store(part as u64, Relaxed);
        PATIENCE.share.store(u64::MAX, Relaxed);
        round_trip_in(&archive, &s, &folder, &options, &format!("content of {part} bytes"));
        let opened = good(open_with(&archive, ""), "some").info().bytes_opened;
        assert!(
            if part == 0 { opened == 0 } else { opened > before },
            "{opened} bytes opened, {before} with less content"
        );
        before = opened;
    }
    // Letters have less content than they take themselves. A program can have some as well: names that follow each other with nothing in between, and here it is another part of this program with every build.
    fs::remove_file(folder.join("letter.mail")).unwrap();
    fs::remove_file(folder.join("plain/3.dat")).unwrap();
    for (ratio, opens) in [(1, false), (100, true)] {
        PATIENCE.ratio.store(ratio, Relaxed);
        good(pack(&archive, &folder, &options), "ratio");
        assert_eq!(good(open_with(&archive, ""), "ratio").info().bytes_opened != 0, opens);
    }
}
/// Pictures of GIF files are opened as well: their dots are only there once, in however many files they are, and all that is odd comes back as it was.
#[test]
fn pictures_that_move() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("gif"), Content::new("gif"));
    let (plain, folder, archive) = (s.join("plain"), s.join("in"), s.join("a.furl"));
    let kinds = [Kind::Code, Kind::Text, Kind::Table, Kind::Zeros];
    let pictures: Vec<Vec<u8>> = kinds.iter().map(|k| c.make(*k, 200_000)).collect();
    let mut packed = 0;
    for (i, p) in pictures.iter().enumerate() {
        save(plain.join(format!("{i}.dat")), p);
        save(folder.join(format!("{i}.dat")), p);
        let odd = GifPacker { every: 700, block: 100, ends: false, ..GifPacker::usual(8) };
        for (packer, width) in [(GifPacker::usual(8), 500), (odd, 400)] {
            let file = packer.file(width, std::slice::from_ref(p), &mut c.rng);
            packed += file.len();
            save(folder.join(format!("{i} {width}.gif")), file);
        }
    }
    // several in one file, that one in another one, cut off, with a packer that does not take the longest string, with sizes that are not true, and what only looks like it
    let all = GifPacker::usual(8).file(500, &pictures, &mut c.rng);
    let short = GifPacker { short: Some(50), ..GifPacker::usual(8) }.file(500, &pictures[..2], &mut c.rng);
    let mut huge = GifPacker::usual(8).file(500, &pictures[..1], &mut c.rng);
    let size = huge.windows(5).position(|w| w == [b',', 0, 0, 0, 0]).unwrap() + 5;
    huge[size..size + 4].fill(0xff);
    save(folder.join("cut off.gif"), &all[..all.len() / 2]);
    save(folder.join("document.doc"), [&[7; 1000][..], &all, &[7; 1000]].concat());
    save(folder.join("short.gif"), short);
    save(folder.join("huge.gif"), huge);
    save(folder.join("nothing.gif"), "GIF89a");
    let chain = b"GIF89a\0\0\0\0\0\0\0!\xfe\xffGIF89a\0\0\0\0\0\0\0!\xfe\xff";
    save(folder.join("many.gif"), chain.repeat(60_000));
    for way in [Fast, Balanced, Little, Much, Folder, Maximum, Ultra] {
        let what = format!("{way:?}");
        let least = good(pack(&archive, &plain, &way.options()), &what).bytes_packed;
        let size = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed;
        let opened = good(open_with(&archive, ""), &what).info().bytes_opened;
        if way == Fast {
            assert_eq!(opened, 0, "the quickest level leaves them closed");
            continue;
        }
        assert!(opened > packed as u64, "{what}: {opened} bytes opened of {packed}");
        // What stays closed is the end of one that is cut off, and the odd one, and who is in a hurry believes the one that says how large it is.
        let odd = ["cut off.gif", "short.gif", "huge.gif"].map(|x| std::fs::metadata(folder.join(x)).unwrap().len());
        let most = least * 11 / 10 + odd.iter().sum::<u64>() + 20_000;
        assert!(size < most, "{what}: {size} bytes, and {least} with the dots alone; {odd:?} may stay closed");
    }
}
/// Bytes that stand in files as letters become bytes again, and what is packed in there is opened, as in e-mails with something attached and in web pages with pictures.
#[test]
fn letters_for_bytes() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("letters"), Content::new("letters"));
    let (plain, folder, archive) = (s.join("plain"), s.join("in"), s.join("a.furl"));
    let mut letters = 0;
    for i in 0..9 {
        let kind = [Kind::Code, Kind::Table, Kind::Text][i % 3];
        let (data, before, behind) = (c.make(kind, 150_000), c.make(Kind::Text, 500), c.make(Kind::Text, 300));
        let stream = Packer::usual(5).pack(&data, &mut c.rng);
        let attached = match i {
            0..3 => data.clone(),
            3..6 => Wrap::Zip.around(&stream, &data, &mut c.rng),
            _ => GifPacker::usual(8).file(400, std::slice::from_ref(&data), &mut c.rng),
        };
        let typist = if i % 3 == 0 { Typist::of_mail() } else { Typist::any(&mut c.rng) };
        let text = typist.set(&attached);
        letters += text.len();
        save(plain.join(format!("{i}.dat")), data);
        // not .eml: in folders that Windows indexes, its search writes a stream into such files soon after, and they have another date then
        save(folder.join(format!("{i}.mail")), [&before[..], b"\r\n\r\n", &text, b"\r\n--\r\n", &behind].concat());
    }
    let mail = fs::read(folder.join("3.mail")).unwrap();
    let whole = Typist::of_mail().set(&mail);
    let odd = letters + whole.len() + mail.len() / 2;
    // cut off, letters that stand for letters, and what only begins like some
    save(folder.join("cut off.mail"), &mail[..mail.len() / 2]);
    save(folder.join("twice.mail"), &whole);
    save(folder.join("short.mail"), "data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7");
    save(folder.join("nothing.mail"), "=".repeat(5000));
    for way in [Fast, Balanced, Little, Much, Folder, Maximum, Ultra] {
        let what = format!("{way:?}");
        let least = good(pack(&archive, &plain, &way.options()), &what).bytes_packed;
        let size = round_trip_in(&archive, &s, &folder, &way.options(), &what).bytes_packed;
        let opened = good(open_with(&archive, ""), &what).info().bytes_opened;
        if way == Fast {
            assert_eq!(opened, 0, "the quickest level leaves them closed");
            continue;
        }
        assert!(opened > letters as u64 && opened < odd as u64, "{what}: {opened} bytes opened, of {letters} to {odd}");
        // the mail that has been cut off has some more, and what stands for letters is opened only once
        let most = least * 11 / 10 + (mail.len() / 2 + mail.len()) as u64 + 20_000;
        assert!(size < most, "{what}: {size} bytes, and {least} without any letters");
    }
}
/// Whatever is attached to an e-mail and lies beside it as well is stored once.
#[test]
fn attached_and_beside_it() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("attached"), Content::new("attached"));
    let (one, both, archive) = (s.join("one"), s.join("both"), s.join("a.furl"));
    let mut mail = b"Content-Transfer-Encoding: base64\r\n\r\n".to_vec();
    let data = c.make(Kind::Program, 400_000);
    let stream = Packer::usual(5).pack(&c.make(Kind::Code, 400_000), &mut c.rng);
    let files = [("program.dll", data.clone()), ("more.zip", Wrap::Zip.around(&stream, &data, &mut c.rng))];
    for (name, bytes) in files {
        mail.extend(Typist::of_mail().set(&bytes));
        mail.extend_from_slice(b"\r\n--next--\r\n");
        save(one.join(name), &bytes);
        save(both.join(name), &bytes);
    }
    save(both.join("letter.mail"), mail);
    for way in [Balanced, Little, Folder, Maximum, Ultra] {
        let [one, both] = [&one, &both].map(|x| good(pack(&archive, x, &way.options()), "size").bytes_packed);
        // the notes take the same, however little is left of the files
        assert!(both < one + 4500, "{way:?}: {one} bytes without the mail, {both} with it");
        round_trip(&s, &s.join("both"), &way.options(), &format!("{way:?}"));
    }
}
/// A page with pictures in it, and an archive that has the same page. In there nobody opens letters, so they stay as they are in the page as well, and it is stored once.
#[test]
fn letters_beside_themselves() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("beside"), Content::new("beside"));
    let (one, both, archive) = (s.join("one"), s.join("both"), s.join("a.furl"));
    let picture = Typist { width: 0, ..Typist::of_mail() }.set(&c.make(Kind::Random, 200_000));
    let page = [&b"<html><img src=\"data:image/png;base64,"[..], &picture, b"\"></html>"].concat();
    let zip = Wrap::Zip.around(&Packer::usual(5).pack(&page, &mut c.rng), &page, &mut c.rng);
    save(one.join("site.zip"), &zip);
    save(both.join("site.zip"), &zip);
    save(both.join("page.html"), &page);
    for way in [Balanced, Little, Folder, Maximum, Ultra] {
        let [one, both] = [&one, &both].map(|x| good(pack(&archive, x, &way.options()), "size").bytes_packed);
        assert!(both < one + 2000, "{way:?}: {one} bytes without the page, {both} with it");
        round_trip(&s, &s.join("both"), &way.options(), &format!("{way:?}"));
    }
}
/// Balanced does not waste its time on what hardly shrinks, like photographs. But of floating-point numbers LZ saves a tenth, because it looks at the place in a number, and the quick codec next to
/// nothing. Two neural networks in one folder were 8 % larger than with 1.5.5, because LZ was never asked.
#[test]
fn numbers_that_hardly_shrink() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("numbers"), Content::new("numbers"));
    // signs and exponents say something, the rest is noise: of 32 bits 29 are left
    let mut numbers = |n: usize| -> Vec<u8> {
        let one = |r: u64| (r as u32 & 0x807f_ffff) | (112 + (r >> 32) as u32 % 32) << 23;
        (0..n).map(|_| one(c.rng.number())).flat_map(u32::to_le_bytes).collect()
    };
    let folder = s.join("in");
    (0..3).for_each(|i| save(folder.join(format!("{i}")), numbers(500_000)));
    let archive = s.join("a.furl");
    for way in [Balanced, Maximum] {
        let r = round_trip_in(&archive, &s, &folder, &way.options(), &format!("{way:?}"));
        assert!(r.bytes_packed * 100 < r.bytes_in * 93, "{way:?}: {} of {} bytes", r.bytes_packed, r.bytes_in);
    }
}
/// The lines of PNG pictures lose their filters in the archive, which makes it smaller, and get them back.
#[test]
fn drawings() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("drawings"), Content::new("drawings"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    // Tiles, which look different every time that their lines have other filters. In the second one nobody knows the filter of the last line,
    // so it has to stay as it is.
    let tile = c.make(Kind::Random, 32 * 128);
    let mut dots = |y: usize, x: usize| tile[y % 32 * 128 + x % 128];
    let mut filters = Rng::from(4);
    let known = Drawing::new((500, 700, 8, 6), &mut dots, &mut |_| 1 + filters.below(4) as u8);
    let mut strange = known.clone();
    let last = strange.content.len() - 2001;
    strange.content[last] = 5;
    let mut sizes = [0; 2];
    for (drawing, size) in [&known, &strange].into_iter().zip(&mut sizes) {
        let stream = Packer::usual(2).pack(&drawing.content, &mut c.rng);
        save(folder.join("a.png"), drawing.file(&stream, &mut c.rng));
        *size = round_trip_in(&archive, &s, &folder, &Maximum.options(), "one").bytes_packed;
        let info = good(open_with(&archive, ""), "one").info().bytes_opened;
        assert!(info * 100 > stream.len() as u64 * 95, "{info} bytes opened of {}", stream.len());
    }
    assert!(sizes[0] * 2 < sizes[1], "{sizes:?}");
    // all kinds of them, large ones in several units, and the same one twice
    for i in 0..12 {
        let size = c.rng.below(if i == 0 { 4 << 20 } else { 300_000 }) + 1000;
        let drawing = Drawing::any(&mut c, size);
        let stream = Packer::any(&mut c.rng).pack(&drawing.content, &mut c.rng);
        let file = drawing.file(&stream, &mut c.rng);
        save(folder.join(format!("{i}.png")), &file);
        if i % 5 == 0 {
            save(folder.join(format!("again/{i}.png")), &file);
        }
    }
    let all = files_in(&folder);
    for way in [Balanced, Little, Maximum] {
        for megabytes in [0, 1] {
            let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
            let what = format!("{way:?}, groups of {megabytes} MB");
            round_trip_in(&archive, &s, &folder, &way.options(), &what);
            let a = good(open_with(&archive, ""), &what);
            for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder()) {
                let (want, n) = (&all[&e.path], c.rng.below(e.size as usize + 1));
                assert!(good(a.whole(i), &what) == *want, "{what}: {} differs", e.path);
                assert!(good(a.read(i as u32, n as u64), &what) == want[..n], "{what}: {n} bytes of {}", e.path);
            }
        }
    }
}
/// Lines as long as they may be to lose their filters, and a byte longer, in pictures that are cut in the middle of them: for every unit whole lines are needed, and there is a limit to how much
/// that may come to.
#[test]
fn drawings_with_long_lines() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("long lines"), Content::new("long lines"));
    const M: u32 = 1 << 20;
    for (k, way) in [Maximum, Ultra].into_iter().enumerate() {
        let folder = s.fresh();
        for (i, (width, height)) in [(M, 1), (M, 2), (M, 4), (M - 1, 3), (M + 1, 2), (M / 2 + 1, 5)]
            .into_iter()
            .enumerate()
            .skip(k)
            .step_by(2 - k)
        {
            let mut noise = Rng::from(c.rng.number());
            let mut dots = |y: usize, x: usize| (x / 900 + y * 5 + noise.below(3)) as u8;
            let drawing = Drawing::new((width, height, 8, 0), &mut dots, &mut |y| 4 - (y % 4) as u8);
            let stream = Packer::any(&mut c.rng).pack(&drawing.content, &mut c.rng);
            save(folder.join(format!("{i}.png")), drawing.file(&stream, &mut c.rng));
        }
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// What the head of a picture says can be nonsense, also such that all sizes fit.
#[test]
fn drawings_with_odd_heads() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("odd heads"), Content::new("odd heads"));
    let (folder, archive, mut packed) = (s.join("in"), s.join("a.furl"), 0);
    // `size`: of a line with its filter. Every picture is another one, or only the first would be opened.
    let mut add = |name: String, size: usize, (width, height, depth, colours): (u32, u32, u8, u8)| {
        let content: Vec<u8> = (0..20_000 / size * size)
            .map(|i| if i % size == 0 { c.rng.below(5) as u8 } else { (i / 7 + c.rng.below(9)) as u8 })
            .collect();
        let height = if height == 1 { (content.len() / size) as u32 } else { height };
        let stream = Packer::usual(5).pack(&content, &mut c.rng);
        packed += stream.len() as u64;
        let drawing = Drawing { width, height, depth, colours, content };
        save(folder.join(name + ".png"), drawing.file(&stream, &mut c.rng));
    };
    // lines without any dots: nothing but filters
    for colours in [0, 2, 3, 4, 6] {
        add(format!("no depth {colours}"), 1, (7, 1, 0, colours));
    }
    for (width, depth, colours) in [
        (160, 3, 0),
        (15, 32, 0),
        (2, 240, 0),
        (30, 16, 3),
        (160, 1, 2),
        (60, 8, 1),
        (60, 8, 5),
        (60, 8, 7),
        (60, 8, 255),
    ] {
        add(format!("{depth} bits, {colours}"), 61, (width, 1, depth, colours));
    }
    add("no width".into(), 1, (0, 1, 8, 0));
    add("no height".into(), 61, (60, 0, 8, 0));
    add("as large as can be".into(), 61, (u32::MAX, u32::MAX, 16, 6));
    add("as it should be".into(), 61, (60, 1, 8, 0));
    for way in [Balanced, Little, Maximum, Ultra] {
        let what = format!("{way:?}");
        round_trip_in(&archive, &s, &folder, &way.options(), &what);
        let opened = good(open_with(&archive, ""), &what).info().bytes_opened;
        assert!(opened * 100 > packed * 95 || !matches!(way, Maximum | Ultra), "{what}: {opened} of {packed} bytes");
    }
}
/// Sounds can be anywhere in what was packed in files: before a picture and behind it, and the dots of a picture can look like one.
#[test]
fn drawings_and_sounds() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("both"), Content::new("both"));
    let folder = s.join("in");
    for i in 0..8 {
        // about every other one has a head
        let sound = c.make(Kind::Sound, 100_000);
        let drawing = Drawing::new((1000, 100, 8, 0), &mut |y, x| sound[y * 1000 + x], &mut |_| 2);
        let [packed, lines] = [&sound, &drawing.content].map(|b| Packer::usual(2).pack(b, &mut c.rng));
        save(folder.join(format!("{i} sound.zip")), Wrap::Zip.around(&packed, &sound, &mut c.rng));
        save(folder.join(format!("{i} drawing.png")), drawing.file(&lines, &mut c.rng));
    }
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
    }
}
/// Streams that are longer than a group, some with a thousand times as much content.
#[test]
fn long_streams() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("streams"), Content::new("streams"));
    let archive = s.join("a.furl");
    let zeros = vec![0; 30 << 20];
    // the standard level judges a stream by how it begins (`sizes_by_looking`), and leaves it closed if that is all zeros
    let mut some = c.make(Kind::Text, 300_000);
    while some.len() < 24 << 20 {
        let n = 1 + c.rng.below(900_000);
        let kind = *c.rng.pick(&[Kind::Code, Kind::Text, Kind::Table, Kind::Zeros, Kind::Random]);
        some.extend(c.make(kind, n));
    }
    for (name, bytes) in [("zeros.gz", &zeros), ("all kinds.gz", &some)] {
        let stream = Packer { block: 1000, ..Packer::usual(0) }.pack(bytes, &mut c.rng);
        let file = Wrap::Gzip.around(&stream, bytes, &mut c.rng);
        let folder = s.join(name);
        save(folder.join(name), &file);
        save(folder.join("small.txt"), c.make(Kind::Text, 1000));
        for (way, megabytes) in
            [(Balanced, 0), (Balanced, 4), (Much, 5), (Maximum, 1), (Maximum, 4), (Maximum, 0), (Ultra, 0)]
        {
            let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
            let what = format!("{name}, {way:?}, groups of {megabytes} MB");
            good(pack(&archive, &folder, &way.options()), &what);
            let a = good(open_with(&archive, ""), &what);
            let info = a.info();
            let (size, opened) = (file.len() as u64, info.bytes_opened);
            // What crosses the border of a group stays closed, which is much in small ones. And a small file with that many
            // zeros does not fit into them.
            let share = match megabytes {
                0 => 97,
                4 if name != "zeros.gz" => 45,
                _ => 0,
            };
            assert!(opened >= size / 100 * share, "{what}: {opened} bytes opened of {size}");
            let most = size / 100 * if share == 0 { 100 } else { 98 } + 3000;
            assert!(info.bytes_packed < most, "{what}: {} bytes of {size}", info.bytes_packed);
            let to = s.fresh();
            good(a.extract_all(&to), &what);
            same(&look(&folder), &look(&to), &what);
            remove_all(&to).unwrap();
        }
    }
}

#[test]
fn parts_of_an_archive() {
    parts_with("partial", 80, 700_000, &[Fast, Balanced, Little, Much]);
}
#[test]
fn parts_of_an_archive_at_the_highest_levels() {
    parts_with("partial too", 25, 400_000, &[Folder, Maximum, Ultra]);
}
fn parts_with(name: &str, files: usize, most: usize, ways: &[Way]) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new(name), Content::new(name));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    some_files(&folder, &mut c, files, most);
    let twin = c.make(Kind::Mixed, 400_000);
    save(folder.join("docs/twin a"), &twin);
    save(folder.join("src/twin b"), &twin);
    // of these a part can be made again, or restored without the rest of its block
    for i in 0..3 {
        let drawing = Drawing::any(&mut c, 200_000);
        let stream = Packer::any(&mut c.rng).pack(&drawing.content, &mut c.rng);
        save(folder.join(format!("docs/{i}.png")), drawing.file(&stream, &mut c.rng));
        save(folder.join(format!("docs/{i}.mail")), any_mail(&mut c, 200_000));
        save(folder.join(format!("docs/{i}.csv")), c.make(Kind::Code, 300_000));
        save(folder.join(format!("src/{i}.dat")), c.make(Kind::Readings, 100_000));
    }
    let all = files_in(&folder);
    for &way in ways {
        good(pack(&archive, &folder, &way.options()), "create");
        let a = good(open_with(&archive, ""), "open");
        let entries = a.entries();
        for round in 0..or_long(10, 60) {
            let which: BTreeSet<u32> = (0..=c.rng.below(5)).map(|_| c.rng.below(entries.len()) as u32).collect();
            let which: Vec<u32> = which.into_iter().collect();
            let (to, what) = (s.fresh(), format!("{way:?}, selection {round}"));
            good(a.extract(&which, &to, &ExtractOptions::default(), NO_PROGRESS, &never()), &what);
            let wanted = |path: &str| {
                let inside = |i: &u32| {
                    let rest = path.strip_prefix(&entries[*i as usize].path[..]);
                    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                };
                which.iter().any(inside)
            };
            let want: Files =
                all.iter().filter(|(path, _)| wanted(path)).map(|(p, d)| (p.clone(), d.clone())).collect();
            same_files(&files_in(&to), &want, &what);
            remove_all(&to).unwrap();
        }
        for _ in 0..or_long(25, 200) {
            let i = c.rng.below(entries.len());
            let e = &entries[i];
            if e.is_folder() {
                continue;
            }
            let (whole, n) = (&all[&e.path], c.rng.below(e.size as usize + 1));
            assert!(good(a.read(i as u32, n as u64), &e.path) == whole[..n], "{way:?}: {n} bytes of {}", e.path);
        }
    }
}

#[test]
fn damage() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("damage"), Content::new("damage"));
    let (folder, archive, bad_file) = (s.join("in"), s.join("a.furl"), s.join("bad.furl"));
    some_files(&folder, &mut c, 30, 120_000);
    let all = files_in(&folder);
    for way in [Store, Balanced, Little, Much] {
        good(pack(&archive, &folder, &way.options()), "create");
        let sound = load(&archive);
        let (rounds, mut noticed) = (or_long(60, 1500), 0);
        for i in 0..rounds {
            let (mut bad, how, r) = (sound.clone(), c.rng.below(8), &mut c.rng);
            let size = bad.len();
            match how {
                0 => bad.truncate(r.below(size)),
                1 => bad.resize(size + 1 + r.below(1000), 7),
                2 if size > 5000 => {
                    let (at, n) = (r.below(size - 4096), r.below(4096));
                    bad[at..at + n].fill(0);
                }
                3 => {
                    if i % 2 == 0 {
                        bad[..64].iter_mut().for_each(|b| *b = r.number() as u8);
                    }
                    bad[r.below(64)] ^= 1;
                }
                _ => {
                    // the end holds the index: hit it often
                    let at = if how < 6 { size - 1 - r.below(size.min(3000)) } else { r.below(size) };
                    bad[at] ^= 1 + r.below(255) as u8;
                }
            }
            save(&bad_file, &bad);
            let Ok(a) = open_with(&bad_file, "") else {
                noticed += 1;
                continue;
            };
            if a.check().is_ok() {
                assert!(how == 1 || bad == sound, "{way:?}: damage of kind {how} went unnoticed");
                continue;
            }
            noticed += 1;
            // what can still be read must be right, and nothing may crash
            for _ in 0..3 {
                let entries = a.entries();
                let Some(e) = entries.get(c.rng.below(entries.len().max(1))) else { break };
                let at = entries.iter().position(|x| x.path == e.path).unwrap();
                if let Some(Ok(data)) = (!e.is_folder()).then(|| a.whole(at)) {
                    assert!(all.get(&e.path) == Some(&data), "a file read from a damaged archive is right");
                }
            }
        }
        assert!(noticed > rounds / 2, "most damage is noticed: {noticed} of {rounds}");
    }
    for n in [0, 1, 7, 8, 63, 64, 65, 1000] {
        save(s.join("junk.furl"), c.make(Kind::Random, n));
        fails(open_with(s.join("junk.furl"), ""), Errc::NotAnArchive, &format!("junk of {n} bytes"));
    }
    fails(open_with(s.join("none.furl"), ""), Errc::NotFound, "missing file");
}

/// The same tree on Windows and on Linux. `trees/windows.furl` and `trees/linux.furl` were made there by 1.5.6, each from files that only this system can have, and every single one is accounted for on
/// the other one: with its name, its date and what has become of it.
#[test]
fn trees_of_another_system() {
    let _alone = alone();
    let s = Scratch::new("trees");
    // 100 ns since 1601: what lies beyond 2038 and 2106 does not fit into 32 bits
    let at = |seconds: i64| ((seconds + 11_644_473_600) * 10_000_000 + 1_234_567) as u64;
    let usual = 1_700_000_000;
    let later = |name: &str| match name {
        "after2038" => 2_200_000_000,
        "after2106" => 4_300_000_000,
        "before1970" => -1_000_000,
        _ => usual,
    };
    let common =
        [("caf\u{e9}", "nfc"), ("cafe\u{301}", "nfd"), ("after2038", "x"), ("after2106", "x"), ("before1970", "x")];
    let linux = [
        ("Case.txt", "Case.txt", "upper"),
        ("case.txt", "case (2).txt", "lower"),
        ("Folder/a", "Folder/a", "1"),
        ("folder/b", "Folder/b", "2"),
        ("run.sh", "run.sh", "#!/bin/sh\necho hi\n"),
        ("secret", "secret", "s"),
        ("a:b*c?.txt", "a\u{f03a}b\u{f02a}c\u{f03f}.txt", "odd"),
        ("con.txt", con_txt(), "con"),
        ("trail. ", "trail._", "t"),
        ("back\\slash", "back\u{f05c}slash", "bs"),
        ("suid", "suid", "x"),
        ("sticky", "sticky", "x"),
    ];
    let windows =
        [("hidden", "h"), ("system", "s"), ("both", "b"), ("readonly", "r"), ("Mixed.TXT", "m"), ("sysdir/x", "x")];
    for tree in ["windows", "linux"] {
        let a = good(open_with(format!("tests/trees/{tree}.furl"), ""), tree);
        good(a.check(), tree);
        let to = s.fresh();
        let r = good(a.extract_all(&to), tree);
        let mut want: Vec<(&str, &str)> = common.to_vec();
        match tree {
            "windows" => want.extend(windows),
            _ => want.extend(linux.map(|(there, here, data)| (if CASE_MATTERS { there } else { here }, data))),
        }
        let folder = to.join("in");
        // links are looked at by themselves
        let mut have = files_in(&folder);
        let links = ["link", "dangling", "dirlink"];
        have.retain(|name, _| !links.iter().any(|x| name == x || name.starts_with(&format!("{x}/"))));
        same_files(&have, &files(want.iter().copied()), tree);
        for (name, _) in &want {
            let m = fs::metadata(folder.join(name)).unwrap();
            assert_eq!(modified(&m), at(later(name)), "{tree}: the date of {name}");
        }
        assert!(fs::read_dir(folder.join("empty folder")).unwrap().next().is_none(), "{tree}");
        if tree == "linux" && HAS_LINKS {
            for (name, target) in [("link", "run.sh"), ("dangling", "nowhere"), ("dirlink", "Folder")] {
                assert_eq!(fs::read_link(folder.join(name)).unwrap(), Path::new(target), "{name}");
            }
        }
        // what a system cannot make is said, and nothing else is
        let mut told: Vec<_> = r.skipped.iter().map(|x| x.path.file_name().unwrap().to_owned()).collect();
        told.sort();
        let left_out = tree == "linux" && !HAS_LINKS;
        assert_eq!(told, if left_out { &["dangling", "dirlink", "link"][..] } else { &[] }, "{tree}: {:?}", r.skipped);
        #[cfg(windows)]
        if tree == "windows" {
            use std::os::windows::fs::MetadataExt;
            const KNOWN: u32 = 1 | 2 | 4; // read-only, hidden, system
            for (name, want) in
                [("hidden", 2), ("system", 4), ("both", 6), ("readonly", 1), ("sysdir", 6), ("Mixed.TXT", 0)]
            {
                let m = fs::metadata(folder.join(name)).unwrap();
                assert_eq!(m.file_attributes() & KNOWN, want, "the attributes of {name}");
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let mode = |name: &str| fs::metadata(folder.join(name)).unwrap().mode() & 0o7777;
            if tree == "linux" {
                // more than people may do by default is never given to anybody, nor are the bits that let a program be somebody else
                assert_eq!((mode("run.sh") & 0o700, mode("suid") & 0o7700), (0o700, 0o700), "programs");
                assert_eq!((mode("secret"), mode("sticky") & 0o7000), (0o600, 0));
            } else {
                assert_eq!((mode("readonly") & 0o222, mode("system") & 0o600), (0, 0o600));
            }
        }
    }
}

/// One bad byte costs the files that need it, and no others. What cannot be made whole does not take the place of an older copy, and nobody finds half a file in the open that was locked away.
#[test]
fn what_damage_does_not_reach() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, mut c) = (Scratch::new("reach"), Content::new("reach"));
    let (folder, archive, bad_file) = (s.join("in"), s.join("a.furl"), s.join("bad.furl"));
    // the copy needs what the long one needs, and the others only what is their own
    let long = c.make(Kind::Random, 2_500_000);
    save(folder.join("a long one"), &long);
    save(folder.join("deep/its copy"), &long);
    save(folder.join("on its own"), c.make(Kind::Random, 700_000));
    save(folder.join("text"), c.make(Kind::Text, 300_000));
    let all = files_in(&folder);
    let password = "a password";
    good(pack(&archive, &folder, &CreateOptions { password: password.into(), ..Fast.options() }), "create");
    let sound = load(&archive);
    assert!(sound.len() < 2 * long.len(), "the copy was packed once more, so this says nothing");
    let (mut both, mut others) = (0, 0);
    for i in 1..or_long(24, 200) {
        let mut bad = sound.clone();
        let at = bad.len() * i / or_long(24, 200);
        bad[at] ^= 1;
        save(&bad_file, &bad);
        let what = format!("byte {at} of {}", bad.len());
        // the index stands twice in there, or it cannot be opened at all
        let Ok(a) = open_with(&bad_file, password) else { continue };
        let to = s.fresh();
        let lost = all_that_is_left(&*a, &all, &to, false).unwrap_or_else(|e| panic!("{what}: {e}"));
        remove_all(&to).unwrap();
        match &lost.iter().map(|x| &x[..]).collect::<Vec<_>>()[..] {
            [] => {} // in a gap, or in the index that is not needed
            ["a long one", "deep/its copy"] => both += 1,
            [one] if ["on its own", "text"].contains(one) => others += 1,
            _ => panic!("{what}: too much is lost: {lost:?}"),
        }
    }
    assert!(both > 5 && others > 1, "{both} and {others} bad bytes were where they should be");
}
/// Packed files are made again from their contents. If a bit of what is damaged lies in the archive as it is, only the files that it is from are lost, and all others come out at once: nobody has to try them one after
/// the other, which only goes so far.
#[test]
fn damaged_contents_of_packed_files() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("damaged contents"), Content::new("damaged contents"));
    let (folder, archive, bad_file) = (s.join("in"), s.join("a.furl"), s.join("bad.furl"));
    for i in 0..24 {
        // small pictures do not get any smaller if there are only a few, and text around them does
        let photo = loop {
            let p = photo(&mut c.rng);
            if (900..4000).contains(&p.len()) {
                break p;
            }
        };
        let text = [c.make(Kind::Text, 4000), photo, c.make(Kind::Text, 4000)].concat();
        let stream = Packer::usual(6).pack(&text, &mut c.rng);
        save(folder.join(format!("{i:03}.gz")), Wrap::Gzip.around(&stream, &text, &mut c.rng));
    }
    for i in 0..300 {
        let size = 500 + c.rng.below(4000);
        save(folder.join(format!("{i:03}.txt")), c.make(Kind::Text, size));
    }
    let all = files_in(&folder);
    good(pack(&archive, &folder, &Maximum.options()), "create");
    let sound = load(&archive);
    let (at, size) = {
        let c = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        let g = &c.index.groups[0];
        let stored = g.blocks.iter().filter(|b| b.codec == Codec::Stored);
        let b = stored.max_by_key(|b| b.pieces.len()).expect("nothing is stored");
        assert!(g.remakes.len() == 24 && b.pieces.len() >= 10, "only {} pieces are stored", b.pieces.len());
        ((g.at + b.at) as usize, b.size as usize)
    };
    for (n, least, most) in [(1, 1, 1), (1, 1, 1), (3000, 1, 5), (size / 2, 4, 20)] {
        let mut bad = sound.clone();
        let from = at + c.rng.below(size - n);
        bad[from..from + n].iter_mut().for_each(|b| *b ^= 0x55);
        save(&bad_file, &bad);
        let what = format!("{n} bytes at {from}, in {size} stored ones from {at} on");
        let (a, to) = (good(open_with(&bad_file, ""), &what), s.fresh());
        let lost = all_that_is_left(&*a, &all, &to, false).unwrap_or_else(|e| panic!("{what}: {e}"));
        assert!((least..=most).contains(&lost.len()), "{what}: {} files are lost", lost.len());
        assert!(lost.iter().all(|name| name.ends_with(".gz")), "{what}: {lost:?} are lost");
        remove_all(&to).unwrap();
    }
}
// The same with everything that files can have in common: groups that copy from others, packed files that are made again from their contents, words, long chains of blocks, passwords, versions, and a program in front. Several
/// places are bad now and then, and nothing depends on whether files are mapped or how many threads there are.
#[test]
fn what_is_left_of_a_damaged_archive() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("leftover"), Content::new("leftover"));
    let folder = s.join("in");
    // three versions of the same files, the second one with a change in the middle and the third one without its beginning
    let kinds = [Kind::Program, Kind::Text, Kind::Table, Kind::Random, Kind::Dense, Kind::Code];
    for (i, kind) in kinds.into_iter().enumerate() {
        let first = c.make(kind, 260_000 + 20_000 * i);
        let changed = [&first[..90_001], b"something new", &first[110_000..]].concat();
        // what is packed in here is somewhere else as well
        let stream = Packer::usual(5).pack(&first, &mut c.rng);
        let packed = Wrap::Zip.around(&stream, &first, &mut c.rng);
        let end = first[130_000..].to_vec();
        for (n, data) in [("1", first), ("2", changed), ("3", end), ("packed", packed)] {
            save(folder.join(n).join(format!("{i}.dat")), data);
        }
        save(folder.join(format!("on its own {i}")), c.make(kind, 150_000));
    }
    (0..8).for_each(|i| save(folder.join(format!("small/{i}.txt")), c.make(Kind::Text, 700 * i)));
    let (mut some, mut many, mut all_of_it) = (0, 0, 0);
    let ways = [
        (Fast, 1, "a.furl"),
        (Balanced, 1, "a.furl"),
        (Maximum, 2, "a.furl"),
        (Fast, 1, "v.furl"),
        (Balanced, 0, "a program"),
    ];
    for (round, (way, megabytes, name)) in ways.into_iter().enumerate() {
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        let password = if round % 2 == 1 { "secret" } else { "" };
        let options = CreateOptions { password: password.into(), ..way.options() };
        let (archive, bad_file, versions) = (s.join(name), s.join(format!("bad {name}")), name == "v.furl");
        let _ = fs::remove_file(&archive);
        if versions {
            let inputs = inputs_in(&folder);
            good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), "a version");
            save(folder.join("small/new.txt"), c.make(Kind::Text, 40_000));
            good(snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()), "another version");
        } else {
            good(pack(&archive, &folder, &options), "create");
        }
        let all = files_in(&folder);
        let mut sound = load(&archive);
        if name == "a program" {
            sound = [handmade::program(70_321, MARK), sound].concat();
        }
        for i in 0..or_long(8, 150) {
            let mut bad = sound.clone();
            let mut places = Vec::new();
            for _ in 0..*c.rng.pick(&[1, 1, 1, 2, 5]) {
                let at = c.rng.place_in(bad.len());
                let n = (*c.rng.pick(&[1, 1, 600, 70_000])).min(bad.len() - at);
                bad[at..at + n].iter_mut().for_each(|x| *x ^= 0x55);
                places.push((at, n));
            }
            save(&bad_file, &bad);
            let what = format!("{name}, {way:?}, round {i}, bad: {places:?} of {}", bad.len());
            let Ok(a) = open_with(&bad_file, password) else { continue };
            if !a.info().flaw.is_empty() {
                continue; // what this is about is another matter, see `torn_writes`
            }
            never_map(i % 3 == 0);
            let to = s.fresh();
            let lost = all_that_is_left(&*a, &all, &to, versions).unwrap_or_else(|e| panic!("{what}: {e}"));
            never_map(false);
            remove_all(&to).unwrap();
            let files = a.entries().iter().filter(|e| !e.is_folder()).count();
            match lost.len() {
                0 => {}
                n if n == files => all_of_it += 1,
                1 => some += 1,
                _ => many += 1,
            }
        }
    }
    assert!(some > 2 && many > 5, "one file was lost {some} times, several {many} times, all {all_of_it} times");
}

/// Every block of some archives is damaged once: words that others are written with, blocks that copy from others over and over, and contents that groups have from earlier ones, whether these are kept or restored again.
#[test]
fn whatever_block_is_damaged() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("each-block"), Content::new("each-block"));
    let (archive, bad_file) = (s.join("a.furl"), s.join("bad.furl"));
    let (mut codecs, mut chains) = (BTreeSet::new(), 0);
    let ways = [
        (Fast, Kind::Program, 0),
        (Maximum, Kind::Text, 0),
        (Balanced, Kind::Text, 1),
        (Maximum, Kind::Program, 1),
        (Maximum, Kind::Table, 0),
        (Balanced, Kind::Mixed, 0),
        // what version 5 of the format has brought
        (Ultra, Kind::Program, 1),
        (Ultra, Kind::Text, 0),
        (Ultra, Kind::Code, 0),
        (Ultra, Kind::Arm, 0),
        (Maximum, Kind::Packed, 0),
        (Fast, Kind::Packed, 1),
    ];
    let mut pictures = 0;
    for (round, (way, kind, megabytes)) in ways.into_iter().enumerate() {
        let folder = s.join(format!("in {round}"));
        // enough for several blocks that need each other
        let (size, count) = if (4..6).contains(&round) { (1_400_000, 4) } else { (230_000, 7) };
        if kind == Kind::Packed {
            // Pictures without their line filters, letters for bytes, with something packed in them as well, and numbers in columns. Each has a twin, and its content stands somewhere else, too.
            for i in 0..3u8 {
                let drawing = Drawing::new(
                    (400 + 50 * u32::from(i), 300, 8, 2),
                    &mut |y, x| (x / 3 + y * 2) as u8 ^ (c.rng.number() as u8 & 1),
                    &mut |y| 1 + (y % 4) as u8,
                );
                let stream = Packer::usual(5).pack(&drawing.content, &mut c.rng);
                let png = drawing.file(&stream, &mut c.rng);
                let dots = c.make(Kind::Code, 180_000);
                let gif = GifPacker::usual(8).file(400, std::slice::from_ref(&dots), &mut c.rng);
                let mail =
                    [b"\r\n\r\n", &Typist::of_mail().set(if i == 0 { &png } else { &gif })[..], b"\r\n--\r\n"].concat();
                let rows = track(&mut c.rng, 9000);
                for (name, data) in [("png", png), ("gif", gif), ("eml", mail), ("bin", rows), ("txt", dots)] {
                    save(folder.join(format!("1/{i}.{name}")), &data);
                    save(folder.join(format!("2/{i}.{name}")), [&data[..], b"more"].concat());
                }
            }
        }
        for i in 0..if kind == Kind::Packed { 0 } else { count } {
            let first = match (way, kind) {
                (Ultra, Kind::Text) => fields(&mut c.rng, 3000 + 500 * i).into_bytes(),
                _ => c.make(kind, size + 25_000 * i),
            };
            save(folder.join(format!("1/{i}")), &first);
            if kind == Kind::Mixed {
                // made again from contents of which some lie in stored blocks
                let stream = Packer::usual(5).pack(&first, &mut c.rng);
                save(folder.join(format!("packed {i}")), Wrap::Zip.around(&stream, &first, &mut c.rng));
            }
            save(folder.join(format!("2/{i}")), [&first[60_000 * (i % 3)..], b"more"].concat());
        }
        let all = files_in(&folder);
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        good(pack(&archive, &folder, &way.options()), "create");
        let sound = load(&archive);
        let index = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("it cannot be opened")).index;
        pictures += index.groups.iter().flat_map(|g| &g.remakes).filter(|x| x.picture.is_some()).count();
        let blocks = index.groups.iter().flat_map(|g| g.blocks.iter().map(move |b| (g.at + b.at, b)));
        let blocks: Vec<_> = blocks.filter(|(_, b)| b.size != 0).collect();
        let step = or_long(1 + blocks.len() / 14, 1);
        for (n, (at, b)) in blocks.iter().enumerate() {
            if n % step != 0 && b.codec != Codec::Dictionary {
                continue;
            }
            codecs.insert(format!("{:?}", b.codec));
            let mut bad = sound.clone();
            // several files can lie in one that is stored
            let places = if b.codec == Codec::Stored { 5 } else { 2 };
            (1..places).for_each(|i| bad[*at as usize + b.size as usize * i / places] ^= 8);
            save(&bad_file, &bad);
            let (a, to) = (good(open_with(&bad_file, ""), "open"), s.fresh());
            KEEP_AT_MOST.store(if n % 2 == 0 { 0 } else { u64::MAX }, Relaxed);
            let lost = all_that_is_left(&*a, &all, &to, false);
            KEEP_AT_MOST.store(u64::MAX, Relaxed);
            let lost = lost.unwrap_or_else(|e| panic!("{way:?}, {kind:?}, block {n}, {:?}: {e}", b.codec));
            assert!(!lost.is_empty(), "{way:?}, block {n}: nobody needs it");
            chains += usize::from(b.codec.is_in_stream() && lost.len() > 4);
            remove_all(&to).unwrap();
        }
    }
    let all_there = ["Dictionary", "Foretold", "Mixed", "Weighed", "Columns"].iter().all(|x| codecs.contains(*x));
    assert!(all_there && chains > 0 && pictures > 0, "only {codecs:?}, {chains} chains, {pictures} pictures");
}
/// What is stored as it is lies side by side in large blocks. A bad place only costs those files that it lies in, and copies of them, however many share the block.
#[test]
fn stored_files_do_not_need_each_other() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("stored"), Content::new("stored"));
    let folder = s.join("in");
    for i in 0..40 {
        let size = 1000 + c.rng.below(60_000);
        save(folder.join(format!("{i:02}")), c.make(Kind::Random, size));
    }
    let (archive, bad_file) = (s.join("a.furl"), s.join("bad.furl"));
    for way in [Store, Fast, Balanced, Maximum] {
        let all = files_in(&folder);
        good(pack(&archive, &folder, &way.options()), "create");
        let sound = load(&archive);
        let index = Container::open(&archive, "", &never()).unwrap_or_else(|_| panic!("it cannot be opened")).index;
        let blocks = index.groups.iter().flat_map(|g| g.blocks.iter().map(move |b| (g.at + b.at, b)));
        let stored: Vec<_> = blocks.filter(|(_, b)| b.codec == Codec::Stored).collect();
        // The end of a file can lie in another block, and what is left over at last is not stored but packed, all of it together.
        let stands_in = |archive: &[u8], data: &[u8]| {
            archive.windows(16).enumerate().any(|(at, x)| x == &data[..16] && archive[at..].starts_with(data))
        };
        let in_one: Vec<&String> = all
            .iter()
            .filter(|(_, data)| stored.iter().any(|(at, b)| stands_in(&sound[*at as usize..][..b.size as usize], data)))
            .map(|(name, _)| name)
            .collect();
        let mut seen = 0;
        for i in 0..or_long(8, 60) {
            let mut bad = sound.clone();
            for _ in 0..1 + i % 3 {
                let (at, b) = c.rng.pick(&stored);
                let block = &mut bad[*at as usize..][..b.size as usize];
                let (at, n) = (c.rng.below(block.len()), *c.rng.pick(&[1, 1, 30_000]));
                block.iter_mut().skip(at).take(n).for_each(|x| *x ^= 4);
            }
            save(&bad_file, &bad);
            let Ok(a) = open_with(&bad_file, "") else { continue };
            let to = s.fresh();
            let what = format!("{way:?}, round {i}");
            let lost = all_that_is_left(&*a, &all, &to, false).unwrap_or_else(|e| panic!("{what}: {e}"));
            // what still stands in there as it was has to come out
            for name in &in_one {
                let stands = stands_in(&bad, &all[*name]);
                assert!(lost.contains(name) != stands, "{what}: {name} stands there: {stands}, but lost are {lost:?}");
            }
            seen += lost.len();
            remove_all(&to).unwrap();
        }
        assert!(seen > 3 && in_one.len() > 25, "{way:?}: {seen} were lost, {} lie in one piece", in_one.len());
        // `Store` does not look for repeats, so there it would lie in the archive twice
        save(folder.join("a copy"), load(folder.join("20")));
    }
}

/// Blocks of memory are used again, with everything that stands in them. No archive may depend on what that was.
#[test]
fn memory_with_words_of_others() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("used-memory"), Content::new("used-memory"));
    let folder = s.join("in");
    // Nobody can foretell what this packer does, so its streams stay closed. Their contents have a place in the group all the same, beside those of streams that are opened.
    let strange = Packer { surprise: Some(2), cuts: Some(2), odd_codes: true, ..Packer::usual(5) };
    for i in 0..6 {
        let text = c.make(Kind::Text, 400_000);
        let stream = if i % 3 == 0 { Packer::usual(5) } else { strange.clone() }.pack(&text, &mut c.rng);
        save(folder.join(format!("{i}.gz")), Wrap::Gzip.around(&stream, &text, &mut c.rng));
        save(folder.join(format!("{i}.txt")), c.make(Kind::Text, 200_000));
    }
    // or a group gets a block of its own that is so large that nobody has used it yet
    let _small = SmallGroups::of(2);
    let archive = s.join("a.furl");
    for way in [Balanced, Little, Much, Folder, Maximum, Ultra] {
        let after = |words: &str| {
            leave_in_memory(words);
            good(pack(&archive, &folder, &way.options()), &format!("{way:?} after \"{words}\""));
            let opened = good(open_with(&archive, ""), "open").info().bytes_opened;
            assert!((1..6 * 400_000).contains(&opened), "{way:?}: {opened} bytes opened, so this says nothing");
            contents_of(&archive)
        };
        let (one, other) = (after("somebody wrote these words before "), after("and others left something different "));
        assert!(one == other, "{way:?}: another archive because of what stood in memory");
    }
}

const SECTOR: u64 = 4096;

/// A PC whose memory is not good: one bit of what has been unpacked is another one, wherever that happens. Every file comes out right in spite of it, and people hear what may be wrong with their PC. A test says the same.
#[test]
fn memory_that_is_not_good() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, mut c) = (Scratch::new("memory"), Content::new("memory"));
    for (way, kind, password) in [
        (Store, Kind::Random, ""),
        (Fast, Kind::Code, ""),
        (Balanced, Kind::Mixed, "secret"),
        (Maximum, Kind::Text, ""),
    ] {
        let (folder, archive) = (s.join(format!("{way:?}")), s.join(format!("{way:?}.furl")));
        for i in 0..20 {
            // one of them is a group of its own, and is made right in its file
            let size = if i == 7 { 1_500_000 } else { 1000 + c.rng.below(200_000) };
            save(folder.join(format!("{i:02}")), c.make(kind, size));
        }
        let all = files_in(&folder);
        good(pack(&archive, &folder, &CreateOptions { password: password.into(), ..way.options() }), "create");
        let a = good(open_with(&archive, password), "open");
        // how many stretches there are
        FAULTY.after.store(1 << 40, Relaxed);
        good(a.check(), "test");
        let count = (1 << 40) - FAULTY.after.swap(-1, Relaxed);
        assert!(count > 2, "{way:?}: only {count}");
        let mut noticed = 0;
        for round in 0..or_long(25, 400) {
            let after = c.rng.below(count as usize) as i64;
            let what = format!("{way:?}, round {round}: after {after} of {count}");
            let to = s.fresh();
            FAULTY.at.store(c.rng.number(), Relaxed);
            FAULTY.after.store(after, Relaxed);
            let r = if round % 3 == 0 { a.test(NO_PROGRESS, &never()) } else { a.extract_all(&to) };
            assert!(FAULTY.after.swap(-1, Relaxed) < 0, "{what}: nothing has happened");
            let r = good(r, &what);
            assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
            if round % 3 != 0 {
                same_files(&files_in(&to), &all, &what);
                remove_all(&to).unwrap();
            }
            noticed += u32::from(r.memory_fails);
        }
        // a bit can lie where nothing of any file is
        assert!(noticed > 15, "{way:?}: people have only heard of it {noticed} times");
        assert!(!good(a.extract_all(&s.fresh()), "extract").memory_fails, "{way:?}: nothing was wrong");
        // whoever tests a new archive before it counts hears of it as well, and the archive is in order
        let options = CreateOptions { password: password.into(), prove: true, ..way.options() };
        for fails in [false, true] {
            FAULTY.at.store(c.rng.number(), Relaxed);
            FAULTY.after.store(if fails { 0 } else { -1 }, Relaxed);
            let r = good(pack(s.join("tested.furl"), &folder, &options), "pack and test");
            FAULTY.after.store(-1, Relaxed);
            assert_eq!(r.memory_fails, fails, "{way:?}");
            good(open_with(s.join("tested.furl"), password).and_then(|a| a.check()), "the archive");
        }
    }
}

/// A disk that does not read some places still has everything else. That has to cost the same files as if just these places had been overwritten, it must not take more than a few tries, and Furl has to say that it is the disk.
#[test]
fn a_disk_with_bad_sectors() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("sectors"), Content::new("sectors"));
    let (archive, overwritten, on_bad_disk) = (s.join("a.furl"), s.join("overwritten.furl"), s.join("bad.furl"));
    // to read every single file takes the longer the slower the method is
    for (way, kind, password, largest, sector) in [
        (Store, Kind::Random, "", 300_000, 4096),
        (Fast, Kind::Program, "", 300_000, 4096),
        (Balanced, Kind::Mixed, "", 300_000, 4096),
        (Balanced, Kind::Random, "secret", 100_000, 512),
        (Maximum, Kind::Text, "secret", 100_000, 512),
        (Ultra, Kind::Code, "", 40_000, 512),
    ] {
        let folder = s.join(format!("{way:?} {kind:?}"));
        for i in 0..30 {
            let size = 1000 + c.rng.below(largest);
            save(folder.join(format!("{i:02}")), c.make(kind, size));
        }
        let all = files_in(&folder);
        good(pack(&archive, &folder, &CreateOptions { password: password.into(), ..way.options() }), "create");
        let sound = load(&archive);
        let index_at = Container::open(&archive, password, &never()).unwrap_or_else(|_| panic!()).header.index_at;
        let (sectors, mut seen) = (index_at / sector, 0);
        assert!(sectors > 20, "{way:?}, {kind:?}: only {index_at} bytes");
        for round in 0..or_long(6, 60) {
            let what = format!("{way:?}, {kind:?}, round {round}");
            let count = 1 + round % 3;
            let places: Vec<_> = (0..count).map(|_| 1 + c.rng.below(sectors as usize - 1) as u64).collect();
            let places: Vec<_> = places.into_iter().map(|n| n * sector..(n + 1) * sector).collect();
            let mut bad = sound.clone();
            for x in &places {
                bad[x.start as usize..(x.end as usize).min(sound.len())].fill_with(|| c.rng.number() as u8);
            }
            save(&overwritten, &bad);
            save(&on_bad_disk, &sound);
            let left = |path: &Path| {
                let (a, to) = (good(open_with(path, password), &what), s.fresh());
                let lost = all_that_is_left(&*a, &all, &to, false).unwrap_or_else(|e| panic!("{what}: {e}"));
                remove_all(&to).unwrap();
                lost
            };
            let expected = left(&overwritten);
            let disk = BadDisk { file: on_bad_disk.clone(), places, code: BAD_SECTOR, ..Default::default() };
            pretend_bad(disk.clone());
            assert_eq!(left(&on_bad_disk), expected, "{what}");
            // once more, to see what people hear and how often the disk is asked
            pretend_bad(disk);
            let (a, to) = (good(open_with(&on_bad_disk, password), &what), s.fresh());
            let (r, t) = (good(a.extract_all(&to), &what), good(a.test(NO_PROGRESS, &never()), &what));
            for r in [&r, &t] {
                assert_eq!((r.skipped.len(), r.disk_fails), (expected.len(), true), "{what}");
                let of_the_disk = |x: &Skipped| x.reason.detail == "The disk can't read part of this file.";
                assert!(r.skipped.iter().all(of_the_disk), "{what}: {:?}", r.skipped);
            }
            let asked = repair(&on_bad_disk).unwrap().refused.len();
            // two blocks can lie on a sector, and in a stored one the place is looked for from both sides
            assert!((1..=8 * count).contains(&asked), "{what}: the disk was asked {asked} times for {count} places");
            seen += expected.len();
            remove_all(&to).unwrap();
        }
        assert!(seen > 3, "{way:?}, {kind:?}: {seen} files were lost");
    }
}

/// Files that are stored side by side: bad sectors in the middle cost those that lie on them, and nobody else. That goes for what lies between two of them as well.
#[test]
fn a_bad_sector_among_stored_files() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("one-sector"), Content::new("one-sector"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for i in 0..300 {
        let size = 2000 + c.rng.below(60_000);
        save(folder.join(format!("{i:03}")), c.make(Kind::Random, size));
    }
    let all = files_in(&folder);
    good(pack(&archive, &folder, &Store.options()), "create");
    let sound = load(&archive);
    let place_of = |data: &[u8]| {
        let at = sound.windows(16).position(|x| x == &data[..16]).unwrap() as u64;
        at..at + data.len() as u64
    };
    let places: BTreeMap<&String, _> = all.iter().map(|(name, data)| (name, place_of(data))).collect();
    // how far apart others are from the first one, in sectors
    let apart: [&[u64]; 5] = [&[], &[2], &[50], &[9, 14, 400], &[3, 6, 9, 12, 15, 18, 700]];
    for round in 0..or_long(5, 40) {
        let first = sound.len() as u64 / SECTOR * (2 + round as u64 % 5) / 8;
        let begin = [0].iter().chain(apart[(round + 2) % 5]).map(|n| (first + n) * SECTOR);
        let sectors: Vec<_> = begin.map(|at| at..at + SECTOR).collect();
        let disk = BadDisk { file: archive.clone(), places: sectors.clone(), code: BAD_SECTOR, ..Default::default() };
        pretend_bad(disk);
        let to = s.fresh();
        good(good(open_with(&archive, ""), "open").extract_all(&to), "extract");
        repair(&archive);
        let there = files_in(&to);
        for (name, place) in &places {
            let lies_on_one = sectors.iter().any(|x| place.start < x.end && x.start < place.end);
            let is = there.get(*name);
            assert_eq!(is.is_none(), lies_on_one, "round {round}: {name} at {place:?}, the sectors are {sectors:?}");
            assert!(is.is_none_or(|is| *is == all[*name]), "round {round}: {name} has other contents");
        }
        remove_all(&to).unwrap();
    }
}

/// A drive that has gone refuses everything. Then nobody goes on asking: the job ends with what the system says, whatever that is.
#[test]
fn a_drive_that_has_gone() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("gone"), Content::new("gone"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for i in 0..20 {
        save(folder.join(format!("{i:02}")), c.make(Kind::Random, 400_000));
    }
    good(pack(&archive, &folder, &Store.options()), "create");
    for (code, lasts) in [(GONE, 0), (BAD_SECTOR, 0), (BAD_SECTOR, 2), (GONE, 1)] {
        let a = good(open_with(&archive, ""), "open");
        let sector = 1_000_000..1_000_000 + SECTOR;
        let places = if lasts == 0 { Vec::new() } else { vec![sector] };
        pretend_bad(BadDisk { file: archive.clone(), places, code, lasts: Some(lasts), ..Default::default() });
        let to = s.fresh();
        for r in [a.extract_all(&to), a.test(NO_PROGRESS, &never())] {
            let e = r.expect_err("the drive has gone");
            assert_eq!((e.code, e.os_code), (Errc::Io, code), "{e:?}, after {lasts}");
        }
        repair(&archive);
        remove_all(&to).unwrap();
    }
}

/// Where a disk refuses everything for a long time, some of it is passed over, and what lies behind it comes out. Somebody who does not want to wait can cancel.
#[test]
fn a_disk_that_takes_its_time() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("slow-disk"), Content::new("slow-disk"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let some = c.make(Kind::Random, 1 << 20);
    for i in 0..64u8 {
        save(folder.join(format!("{i:02}")), some.iter().map(|b| b.wrapping_add(i)).collect::<Vec<u8>>());
    }
    let all = files_in(&folder);
    good(pack(&archive, &folder, &Store.options()), "create");
    // five refusals take a minute
    let (takes, refused) = (Duration::from_secs(12), 8 << 20..24 << 20);
    let disk = BadDisk { file: archive.clone(), places: vec![refused], code: BAD_SECTOR, takes, ..Default::default() };
    let to = s.join("out");
    let tries = salvage::TRIES.load(Relaxed);
    for threads in [1, 0, 0, 2, 4, 8] {
        pretend_bad(disk.clone());
        let a = good(open_with(&archive, ""), "open");
        let options = ExtractOptions { threads, ..Default::default() };
        let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), "extract");
        let asked = repair(&archive).unwrap().refused.len();
        let there = files_in(&to);
        assert!(there.iter().all(|(name, data)| all[name] == *data) && r.disk_fails);
        // the same place never has other contents than before, so nobody has to look for whoever is to blame
        assert_eq!(salvage::TRIES.load(Relaxed), tries, "{threads} threads");
        // What lies before it, and behind it as well but for what may have been passed over. With many threads, that is up to chance: all of them can ask for something bad before one of them has read something good.
        for (i, name) in all.keys().enumerate() {
            let is_near = if threads == 1 { (7..28).contains(&i) } else { i >= 7 };
            assert!(is_near || there.contains_key(name), "{name} is far from it and did not come out");
        }
        let most = if threads == 1 { 20 } else { 150 };
        let is = format!("{} files are there, and the disk was asked {asked} times", there.len());
        assert!(there.len() <= 48 && asked < most, "{threads} threads: {is}");
        remove_all(&to).unwrap();
    }

    // Whoever cancels does not have to wait until the disk has refused everything: each thread hears of it after the place that it is asking for.
    let stop = StopToken::new();
    pretend_bad(BadDisk { cancels: Some((3, stop.clone())), ..disk });
    let a = good(open_with(&archive, ""), "open");
    fails(a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &stop), Errc::Cancelled, "cancelled");
    let asked = repair(&archive).unwrap().refused.len();
    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    assert!((3..=3 + threads).contains(&asked), "the disk was asked {asked} times, with {threads} threads");
}

/// A disk that dies reads a place now, and refuses it a moment later. Whenever that happens, no other files are lost than if the place had been bad from the start.
#[test]
fn a_disk_that_gets_worse() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("worse"), Content::new("worse"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    let tries = salvage::TRIES.load(Relaxed);
    // of a stored block only some bytes are lost, of all others the whole
    for (kind, way, password) in [(Kind::Random, Store, ""), (Kind::Text, Fast, ""), (Kind::Random, Store, "secret")] {
        for i in 0..3000 {
            save(folder.join(format!("{i:04}")), c.make(kind, 4000));
        }
        let options = CreateOptions { password: password.into(), ..way.options() };
        good(pack(&archive, &folder, &options), "create");
        let size = load(&archive).len() as u64;
        let sector = |at: u64| at / 4096 * 4096..(at / 4096 + 1) * 4096;
        let (first, second) = (sector(size / 10), sector(size / 10 * 6));
        let test = |places: &[&Range<u64>], later: Option<(usize, Range<u64>)>| {
            let places = places.iter().copied().cloned().collect();
            pretend_bad(BadDisk { file: archive.clone(), places, later, code: BAD_SECTOR, ..Default::default() });
            let r = open_with(&archive, password).and_then(|a| a.test_with_threads(1, NO_PROGRESS, &never()));
            let asked = repair(&archive).unwrap().asked;
            let lost: BTreeSet<PathBuf> = good(r, "test").skipped.into_iter().map(|x| x.path).collect();
            (lost, asked)
        };
        let (most, asked) = test(&[&first, &second], None);
        let few = test(&[&first], None).0;
        assert!(few.len() < most.len() && few.is_subset(&most) && most.len() < 3000, "{way:?}: this says nothing");
        for after in (0..asked).step_by(asked / 25 + 1) {
            let lost = test(&[&first], Some((after, second.clone()))).0;
            let is =
                format!("{way:?}, after {after} of {asked}: {} files are lost, and not {}", lost.len(), most.len());
            assert!(lost.is_subset(&most) && few.is_subset(&lost), "{is}");
        }
    }
    assert_eq!(salvage::TRIES.load(Relaxed), tries, "it was not known which files are lost");
}

/// A larger bad place can take a minute by itself, sector by sector. That says nothing about what lies behind it, so none of that is passed over.
#[test]
fn a_larger_bad_place_on_a_slow_disk() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("larger-place"), Content::new("larger-place"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for i in 0..40 {
        save(folder.join(format!("{i:02}")), c.make(Kind::Random, 1 << 20));
    }
    let all = files_in(&folder);
    good(pack(&archive, &folder, &Store.options()), "create");
    // Ten sectors take as long as a disk may refuse everything. The second place goes on in the next block, so nothing good is read after most of it.
    let takes = Duration::from_secs(6);
    for refused in [8 << 20..(8 << 20) + (64 << 10), (12 << 20) - (64 << 10)..(12 << 20) + (64 << 10)] {
        pretend_bad(BadDisk {
            file: archive.clone(),
            places: vec![refused.clone()],
            code: BAD_SECTOR,
            takes,
            ..Default::default()
        });
        let (a, to) = (good(open_with(&archive, ""), "open"), s.fresh());
        // one thread, as others that read somewhere else at the same time would show that the disk still works
        let options = ExtractOptions { threads: 1, ..Default::default() };
        good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), "extract");
        let asked = repair(&archive).unwrap().refused.len();
        let there = files_in(&to);
        assert!(there.iter().all(|(name, data)| all[name] == *data));
        assert!(there.len() >= 38, "only {} of 40 files are there, and only {refused:?} is bad", there.len());
        assert!(asked < 30, "the disk was asked {asked} times for what it cannot read");
        remove_all(&to).unwrap();
    }
}

/// Sets it off after some time, up to that many microseconds.
fn stop_later(c: &mut Content, most: usize) -> StopToken {
    let (stop, delay) = (StopToken::new(), Duration::from_micros(c.rng.below(most) as u64));
    let mine = stop.clone();
    std::thread::spawn(move || {
        std::thread::sleep(delay);
        mine.stop();
    });
    stop
}
#[test]
fn cancelling() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("cancel"), Content::new("cancel"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for (i, &kind) in Kind::ALL[..6].iter().enumerate() {
        save(folder.join(format!("f{i}")), c.make(kind, 12_000_000));
    }
    let code = c.make(Kind::Code, 12_000_000);
    save(folder.join("f.gz"), Wrap::Gzip.around(&Packer::usual(1).pack(&code, &mut c.rng), &code, &mut c.rng));
    good(pack(&archive, &folder, &Balanced.options()), "create");
    let (before, inputs, all) = (load(&archive), inputs_in(&folder), files_in(&folder));
    let mut cancelled = 0;
    for _ in 0..or_long(6, 40) {
        let stop = stop_later(&mut c, 90_000);
        match create(&archive, &inputs, &Balanced.options(), NO_PROGRESS, &stop) {
            Ok(_) => save(&archive, &before),
            Err(e) => {
                assert_eq!(e.code, Errc::Cancelled);
                assert!(load(&archive) == before, "the old archive is untouched");
                cancelled += 1;
            }
        }
        let files = fs::read_dir(s.path()).unwrap().filter(|e| e.as_ref().unwrap().path().is_file());
        assert_eq!(files.count(), 1, "no temporary files stay");
    }
    let a = good(open_with(&archive, ""), "open");
    for _ in 0..or_long(6, 40) {
        let (stop, to) = (stop_later(&mut c, 60_000), s.fresh());
        if let Err(e) = a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &stop) {
            assert_eq!(e.code, Errc::Cancelled);
            cancelled += 1;
            // whatever is there is complete
            for (name, data) in files_in(&to) {
                assert!(all[&name] == data, "{name} is complete");
            }
        }
    }
    assert!(cancelled > 0);
}

/// So many files that threads of their own write and close them. Whether somebody stops that, or one of them cannot be written: what is there is complete,
/// and nobody waits for ever.
#[test]
fn many_small_files() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("many"), Content::new("many"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for i in 0..600 {
        let size = c.rng.size(40_000);
        save(folder.join(format!("{}/{i}", i % 7)), c.any(size));
    }
    let all = files_in(&folder);
    for way in [Fast, Little, Maximum, Ultra] {
        good(pack(&archive, &folder, &way.options()), "create");
        let a = good(open_with(&archive, ""), "open");
        for threads in [2, 8, 40] {
            let (what, to) = (format!("{way:?}, {threads} threads"), s.fresh());
            let options = ExtractOptions { threads, ..Default::default() };
            good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            assert!(files_in(&to) == all, "{what}");
            let mut cancelled = 0;
            for _ in 0..or_long(6, 60) {
                let (stop, to) = (stop_later(&mut c, 30_000), s.fresh());
                if let Err(e) = a.extract(&[], &to, &options, NO_PROGRESS, &stop) {
                    assert_eq!(e.code, Errc::Cancelled, "{what}");
                    cancelled += 1;
                }
                files_in(&to).iter().for_each(|(name, data)| assert!(all[name] == *data, "{what}: {name}"));
            }
            assert!(cancelled != 0 || threads != 2, "{what}: nobody has stopped it");
            // where one of them belongs lies a folder with something in it
            let to = s.fresh();
            save(to.join("3/241/mine"), "mine");
            let done = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            assert!(done.skipped.len() == 1 && done.skipped[0].path.ends_with("241"), "{what}: {:?}", done.skipped);
            let (mut there, mut others) = (files_in(&to), all.clone());
            assert_eq!(there.remove("3/241/mine").as_deref(), Some(&b"mine"[..]), "{what}");
            others.remove("3/241");
            assert!(there == others, "{what}: what lies beside a folder that is in the way");
        }
    }
}

/// On Windows links are followed. Up to 1.5.4 those to files came out as empty files, and nobody was told.
#[test]
fn links_are_followed() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("links"), Content::new("links"));
    let (folder, far) = (s.join("in"), s.join("far"));
    let (inside, outside) = (c.make(Kind::Text, 300_000), c.make(Kind::Code, 200_000));
    save(folder.join("sub/real"), &inside);
    save(far.join("below/file"), &outside);
    if HAS_LINKS || !link_to(&far.join("below/file"), &folder.join("to a file")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    save(s.join("gone"), "");
    for (there, link) in [
        (folder.join("sub/real"), folder.join("to one of ours")),
        (far.clone(), folder.join("to a folder")),
        (folder.join("sub"), folder.join("to a folder of ours")),
        (folder.clone(), folder.join("sub/in circles")),
        (folder.clone(), far.join("back")),
        (far.clone(), far.join("below/up")),
        (s.join("gone"), folder.join("to nothing")),
    ] {
        assert!(link_to(&there, &link), "{}", link.display());
    }
    fs::remove_file(s.join("gone")).unwrap();
    let want = files([
        ("sub/real", &inside),
        ("to one of ours", &inside),
        ("to a folder of ours/real", &inside),
        ("to a file", &outside),
        ("to a folder/below/file", &outside),
    ]);
    let look_at = |archive: &Path, r: Result<Stats>, want: &Files, what: &str| {
        let r = good(r, what);
        let left_out: Vec<_> = r.skipped.iter().map(|x| x.path.clone()).collect();
        // what holds these inputs is not packed itself, so somebody has to be told: once, although three links lead there
        assert_eq!(left_out, [folder.join("to nothing"), folder.join("sub/in circles")], "{what}");
        let to = s.fresh();
        good(open_with(archive, "").and_then(|a| a.extract_all(&to)), what);
        same_files(&files_in(&to), want, what);
    };
    for name in ["a.furl", "a.zip", "a.7z", "a.tar"] {
        for way in [Fast, Balanced, Maximum, Ultra] {
            let archive = s.join(name);
            let r = pack(&archive, &folder, &way.options());
            look_at(&archive, r, &want, &format!("{name}, {way:?}"));
        }
    }
    // a link that is named itself, and a file that changes behind one
    good(make(s.join("one.furl"), &[input(folder.join("to a file"), "x")], &Balanced.options()), "one");
    assert!(good(open_with(s.join("one.furl"), ""), "one").whole(0).unwrap() == outside);
    let versions = s.join("v.furl");
    let keep = || snapshot(&versions, &inputs_in(&folder), &Balanced.options(), NO_PROGRESS, &never());
    look_at(&versions, keep(), &want, "a version");
    let (changed, mut want) = (c.make(Kind::Code, 200_000), want);
    save(far.join("below/file"), &changed);
    want.insert("to a file".into(), changed.clone());
    want.insert("to a folder/below/file".into(), changed);
    look_at(&versions, keep(), &want, "the next version");
}
/// What people have not chosen themselves only gets into an archive if they want that: links that lead out of it can be left out, or the job asks.
#[test]
fn links_that_lead_outside() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("outside"), Content::new("outside"));
    let (folder, far) = (s.join("in"), s.join("far"));
    let (inside, outside) = (c.make(Kind::Text, 50_000), c.make(Kind::Code, 40_000));
    save(folder.join("sub/real"), &inside);
    save(far.join("below/file"), &outside);
    if HAS_LINKS || !link_to(&far.join("below/file"), &folder.join("to a file")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    ["gone", "in/gone"].iter().for_each(|name| save(s.join(name), ""));
    for (there, link) in [
        (folder.join("sub/real"), "to one of ours"),
        (folder.join("sub"), "to a folder of ours"),
        (folder.clone(), "sub/in circles"),
        (folder.join("gone"), "sub/to nothing of ours"),
        // the others lead outside
        (far.clone(), "to a folder"),
        (far.join("below"), "sub/out"), // which is also found behind the link to that folder
        (s.join("gone"), "to nothing"),
        (s.join("."), "up"),
    ] {
        assert!(link_to(&there, &folder.join(link)), "{link}");
    }
    assert!(junction_to(&far, &folder.join("for old programs")));
    hide_link(&folder.join("for old programs"));
    ["gone", "in/gone"].iter().for_each(|name| fs::remove_file(s.join(name)).unwrap());

    let out = |links: &[(&str, &Path)]| -> Vec<LinkOutside> {
        links.iter().map(|(link, to)| LinkOutside { path: folder.join(link), to: to.to_path_buf() }).collect()
    };
    // `far` and the like may be written in another way
    let real = |x: &[LinkOutside]| -> Vec<LinkOutside> {
        let real = |x: &Path| fs::canonicalize(x).unwrap_or_else(|_| fs::canonicalize(s.path()).unwrap().join("gone"));
        x.iter().map(|x| LinkOutside { path: x.path.clone(), to: real(&x.to) }).collect()
    };
    let (one, below, gone) = (far.join("below/file"), far.join("below"), s.join("gone"));
    let can_follow = out(&[("sub\\out", &below), ("to a file", &one), ("to a folder", &far)]);
    let all_out = out(&[
        ("sub\\out", &below),
        ("to a file", &one),
        ("to a folder", &far),
        ("to nothing", &gone),
        ("up", s.path()),
    ]);
    let ours =
        files([("in/sub/real", &inside), ("in/to one of ours", &inside), ("in/to a folder of ours/real", &inside)]);
    let mut with_all = ours.clone();
    for name in ["in/to a file", "in/to a folder/below/file", "in/sub/out/file"] {
        with_all.insert(name.into(), outside.clone());
    }
    let options = |links: LinksOutside| CreateOptions { links_outside: links, ..Fast.options() };
    // hears of everything that was asked
    let asked = Arc::new(Mutex::new(Vec::new()));
    let ask = |answer: AboutLinks| {
        let asked = asked.clone();
        LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], more| {
            assert!(!more, "behind these there are no others");
            asked.lock().unwrap().push(links.to_vec());
            answer
        }))
    };
    let look_at = |archive: &Path, want: &Files, what: &str| {
        let to = s.fresh();
        good(open_with(archive, "").and_then(|a| a.extract_all(&to)), what);
        same_files(&files_in(&to), want, what);
        let a = good(open_with(archive, ""), what);
        let folders: BTreeSet<_> = a.entries().iter().filter(|e| e.is_folder()).map(|e| e.path.clone()).collect();
        for name in ["in/to a folder", "in/sub/out"] {
            assert_eq!(folders.contains(name), want.len() > 3, "{what}: nothing is left of {name}");
        }
    };
    for name in ["a.furl", "a.zip", "a.7z", "a.tar", "versions"] {
        let archive = s.join(name);
        let make = |links: LinksOutside| match name {
            "versions" => snapshot(&s.join("v.furl"), &[input(&folder, "")], &options(links), NO_PROGRESS, &never()),
            _ => make(&archive, &[input(&folder, "")], &options(links)),
        };
        let archive = if name == "versions" { s.join("v.furl") } else { archive.clone() };
        let contents = |what: &str, links: LinksOutside, want: &Files, told: &[LinkOutside], skipped: usize| {
            let what = format!("{name}, {what}");
            let r = good(make(links), &what);
            assert_eq!(real(&r.links_outside), real(told), "{what}");
            let as_people_know_it = |x: &LinkOutside| !x.to.to_string_lossy().starts_with(r"\\?\");
            assert!(r.links_outside.iter().all(as_people_know_it), "{what}: {:?}", r.links_outside);
            let left_out: Vec<_> = r.skipped.iter().map(|x| x.path.display().to_string()).collect();
            assert_eq!(left_out.len(), skipped, "{what}: {left_out:?}");
            look_at(&archive, want, &what);
            if name == "a.furl" { contents_of(&archive) } else { load(&archive) }
        };
        // twice nothing of ours, in a folder and behind the link to it; then also nothing outside, and up
        let followed = contents("follow", LinksOutside::Follow, &with_all, &can_follow, 4);
        contents("leave out", LinksOutside::LeaveOut, &ours, &all_out, 2);
        assert!(asked.lock().unwrap().is_empty());
        // whatever the answer is, people hear of the links that nobody could follow, and that were not in the question
        for (answer, want) in [(AboutLinks::Follow, &with_all), (AboutLinks::LeaveOut, &ours)] {
            let what = format!("{answer:?} is the answer");
            let all = contents(&what, ask(answer), want, &can_follow, 4);
            // versions become more, and how 7-Zip packs is up to 7-Zip
            let same = all == followed || ["versions", "a.7z"].contains(&name);
            assert!(same || answer == AboutLinks::LeaveOut, "{name}, {what}: not the same archive");
            let asked = std::mem::take(&mut *asked.lock().unwrap());
            assert_eq!(asked.iter().map(|x| real(x)).collect::<Vec<_>>(), [real(&can_follow)], "{name}, {what}");
        }
        let before = load(&archive);
        fails(make(ask(AboutLinks::Abort)), Errc::Cancelled, name);
        assert!(load(&archive) == before, "{name}: nothing happens to the archive");
        asked.lock().unwrap().clear();
    }
    // what is still to be done counts everything once
    let seen = Mutex::new(Progress::default());
    let note = |p: &Progress| *seen.lock().unwrap() = p.clone();
    let (archive, ask_first) = (s.join("p.furl"), options(ask(AboutLinks::Follow)));
    let r = good(create(&archive, &[input(&folder, "")], &ask_first, Some(&note), &never()), "with a question");
    let seen = seen.into_inner().unwrap();
    assert_eq!((seen.bytes_total, seen.files_total), (r.bytes_in, r.files));
    asked.lock().unwrap().clear();
    // Nobody is asked about links that nobody could follow, or about none.
    for name in ["to a file", "to a folder", "sub/out", "up", "to nothing"] {
        let link = folder.join(name);
        if name != "up" && name != "to nothing" {
            fs::remove_dir(&link).or_else(|_| fs::remove_file(&link)).unwrap();
        }
    }
    for left in [2, 0] {
        let r = good(make(s.join("b.furl"), &[input(&folder, "")], &options(ask(AboutLinks::Abort))), "nothing to ask");
        assert_eq!((r.links_outside.len(), r.skipped.len()), (0, 2 + left));
        ["up", "to nothing"].iter().for_each(|name| {
            _ = fs::remove_dir(folder.join(name)).or_else(|_| fs::remove_file(folder.join(name)));
        });
    }
    assert!(asked.lock().unwrap().is_empty());
    // whoever names a link has chosen what is behind it
    assert!(link_to(&far, &s.join("chosen")));
    let r = good(make(s.join("c.furl"), &[s.join("chosen").into()], &options(LinksOutside::LeaveOut)), "a chosen link");
    assert_eq!((r.files, r.links_outside.len(), r.skipped.len()), (1, 0, 0));
}
/// While somebody thinks about the answer, somebody else lets a link lead to another place, or puts one where a file or folder was. Whatever the answer is, nothing goes in from there: nobody has heard of it.
#[test]
fn links_that_change_while_somebody_is_asked() {
    let _alone = alone();
    // The first link that is changed was in no question, as it leads to something that is packed anyway. `at`: the question after which that happens.
    for (link, was, at, answers, want) in [
        ("in/inner", "in/own", 0, &[AboutLinks::LeaveOut][..], &["in/own"][..]),
        ("in/inner folder", "in/sub", 0, &[AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        ("in/plans", "far", 0, &[AboutLinks::Follow, AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        (
            "in/inner",
            "in/own",
            1,
            &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut],
            &["in/own", "in/plans/file"],
        ),
        (
            "in/plans",
            "far",
            1,
            &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut],
            &["in/inner", "in/own"],
        ),
        (
            "far/more",
            "other",
            1,
            &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut],
            &["in/inner", "in/own", "in/plans/file"],
        ),
        // a file and a folder, which were no links when the question came
        ("in/alone", "in/alone", 0, &[AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        ("in/lonely", "in/lonely", 0, &[AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        (
            "in/alone",
            "in/alone",
            1,
            &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut],
            &["in/plans/file"],
        ),
        // the same, and links lead to them
        ("in/own", "in/own", 0, &[AboutLinks::LeaveOut], &["in/sub/file"]),
        ("in/sub", "in/sub", 0, &[AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        ("in/sub", "in/sub", 0, &[AboutLinks::Follow, AboutLinks::LeaveOut], &["in/inner", "in/own"]),
        ("in/own", "in/own", 1, &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut], &["in/plans/file"]),
        ("far/file", "far/file", 1, &[AboutLinks::Follow, AboutLinks::Follow, AboutLinks::LeaveOut], &["in/own"]),
    ] {
        for kind in ["a.furl", "a.zip", "v.furl"] {
            let what = format!("{kind}, {link} after question {at}");
            let s = Scratch::new("links-change");
            for name in ["in/own", "in/sub/file", "in/alone", "in/lonely/file", "far/file", "other/file"] {
                save(s.join(name), name);
            }
            // the same names, and the same size
            save(s.join("private/file"), "PRIVATE");
            save(s.join("private/letter"), "PRIVATE");
            if HAS_LINKS || !link_to(&s.join("in/own"), &s.join("in/inner")) {
                return println!("Links go into archives as links here, or nobody may make any");
            }
            for (link, there) in [("in/inner folder", "in/sub"), ("in/plans", "far"), ("far/more", "other")] {
                assert!(link_to(&s.join(there), &s.join(link)), "{link}");
            }
            assert!(real(&s.join(link)) == real(&s.join(was)));
            let asked = Arc::new(Mutex::new(Vec::new()));
            let (count, says) = (asked.clone(), answers.to_vec());
            let (path, to) = (s.join(link), s.join(if s.join(was).is_dir() { "private" } else { "private/letter" }));
            let ask = LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], _| {
                let mut asked = count.lock().unwrap();
                if asked.len() == at {
                    let is_folder = !path.is_symlink() && path.is_dir();
                    if is_folder {
                        remove_all(&path)
                    } else {
                        fs::remove_dir(&path).or_else(|_| fs::remove_file(&path))
                    }
                    .unwrap();
                    assert!(link_to(&to, &path));
                }
                asked.push(links.iter().map(|x| x.path.clone()).collect::<Vec<_>>());
                says.get(asked.len() - 1).copied().unwrap_or(AboutLinks::Abort)
            }));
            let options = CreateOptions { links_outside: ask, ..at_level(Level::Fast) };
            let (archive, inputs) = (s.join(kind), [Input::from(s.join("in"))]);
            let r = match kind {
                "v.furl" => snapshot(&archive, &inputs, &options, NO_PROGRESS, &never()),
                _ => make(&archive, &inputs, &options),
            };
            let (r, asked) = (good(r, &what), asked.lock().unwrap().clone());
            let to = s.fresh();
            good(good(open_with(&archive, ""), &what).extract_all(&to), &what);
            let there = files_in(&to);
            assert!(!there.values().any(|x| x == b"PRIVATE"), "{what}: nobody has agreed to this: {:?}", there.keys());
            for name in want {
                assert!(there.contains_key(*name), "{what}: {name} is missing: {:?}", there.keys());
            }
            assert_eq!(asked.len(), answers.len(), "{what}: {asked:?}");
            // whoever said no in the end is told what has been left out, and whoever was asked once more, about this link
            assert!(
                r.links_outside.iter().any(|x| x.path.ends_with(Path::new(link).file_name().unwrap())),
                "{what}: {:?}",
                r.links_outside
            );
        }
    }
}
/// Links to one place, and in there others to other places. Whoever has agreed to the first one has not heard of those, so there is a second question about them, and nothing goes in that nobody has seen.
#[test]
fn links_behind_links() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("behind-links"), Content::new("behind-links"));
    let names = ["in/own", "far/file", "far/sub/deep", "private/letter", "other/file", "last/file"];
    let data: Vec<_> = names.iter().map(|_| c.make(Kind::Text, 5_000)).collect();
    names.iter().zip(&data).for_each(|(name, data)| save(s.join(name), data));
    if HAS_LINKS || !link_to(&s.join("far/sub/deep"), &s.join("in/note")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    save(s.join("gone"), "");
    for (link, there) in [
        ("in/plans", "far"),
        ("far/letter", "private/letter"),
        ("far/other", "other"),
        ("other/further", "last"),
        // nothing new, or nothing at all
        ("far/sub again", "far/sub"),
        ("other/deep", "far/sub/deep"),
        ("far/home", "in"),
        ("far/to nothing", "gone"),
    ] {
        assert!(link_to(&s.join(there), &s.join(link)), "{link}");
    }
    fs::remove_file(s.join("gone")).unwrap();
    let first = ["in/note", "in/plans"];
    let second = ["in/plans/letter", "in/plans/other", "in/plans/other/further"];
    let ours = files([("in/own", &data[0])]);
    let mut agreed = ours.clone();
    agreed.extend(files([("in/note", &data[2]), ("in/plans/file", &data[1]), ("in/plans/sub/deep", &data[2])]));
    let mut all = agreed.clone();
    all.extend(files([
        ("in/plans/letter", &data[3]),
        ("in/plans/other/file", &data[4]),
        ("in/plans/other/deep", &data[2]),
        ("in/plans/other/further/file", &data[5]),
    ]));
    let options = |links: LinksOutside| CreateOptions { links_outside: links, ..Fast.options() };
    let inputs = [input(s.join("in"), "")];
    let add = UpdateRequest { add: inputs.to_vec(), ..Default::default() };
    // a new archive of two kinds, one that something is added to, and a new version
    for kind in ["new.furl", "new.zip", "added.furl", "versions.furl"] {
        let archive = s.join(kind);
        let make = |links: LinksOutside| match kind {
            "added.furl" => {
                save(s.join("before"), "before");
                good(make(&archive, &[s.join("before").into()], &Fast.options()), kind);
                update(&archive, &add, &options(links), NO_PROGRESS, &never())
            }
            "versions.furl" => snapshot(&archive, &inputs, &options(links), NO_PROGRESS, &never()),
            _ => make(&archive, &inputs, &options(links)),
        };
        for (answers, want, left) in [
            (&[AboutLinks::LeaveOut][..], &ours, &first[..]),
            (&[AboutLinks::Follow, AboutLinks::LeaveOut], &agreed, &second[..2]),
            (&[AboutLinks::Follow, AboutLinks::Follow], &all, &[]),
        ] {
            let what = format!("{kind}, {answers:?}");
            let questions = Arc::new(Mutex::new(Vec::new()));
            let (asked, answer) = (questions.clone(), answers.to_vec());
            let ask = LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], more| {
                let mut asked = asked.lock().unwrap();
                asked.push((more, links.to_vec()));
                answer[asked.len() - 1]
            }));
            let r = good(make(ask), &what);
            // which links, and where they lead
            let link = |name: &&str| (s.join(name), real(&s.join(name)).unwrap());
            let shown = |links: &[LinkOutside]| -> Vec<_> {
                links.iter().map(|x| (x.path.clone(), real(&x.to).unwrap())).collect()
            };
            let questions: Vec<_> = questions.lock().unwrap().iter().map(|(more, x)| (*more, shown(x))).collect();
            let want_asked = [(false, &first[..]), (true, &second[..])];
            let want_asked: Vec<_> =
                want_asked.iter().take(answers.len()).map(|(more, x)| (*more, x.iter().map(link).collect())).collect();
            assert_eq!(questions, want_asked, "{what}");
            for name in left {
                assert!(r.links_outside.iter().any(|x| x.path == s.join(name)), "{what}: nobody says what is missing");
            }
            // what leads to nothing is missing as soon as somebody wants to go there, whatever else is left out
            let missing: Vec<_> = r.skipped.iter().map(|x| x.path.clone()).collect();
            let goes_there = answers[0] == AboutLinks::Follow;
            assert_eq!(missing, Vec::from_iter(goes_there.then(|| s.join("in/plans/to nothing"))), "{what}");
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), &what);
            let mut found = files_in(&to);
            found.retain(|name, _| name.starts_with("in/"));
            same_files(&found, want, &what);
            let entries = good(open_with(&archive, ""), &what);
            for name in left {
                assert!(entries.entries().iter().all(|e| e.path != *name), "{what}: something is left of {name}");
            }
        }
        // whoever is not asked gets the same as somebody who agrees to everything
        good(make(LinksOutside::Follow), kind);
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), kind);
        let mut found = files_in(&to);
        found.retain(|name, _| name.starts_with("in/"));
        same_files(&found, &all, kind);
        // and nothing happens if somebody has second thoughts
        let before = load(&archive);
        let ask = LinksOutside::Ask(Arc::new(
            |_: &[LinkOutside], more| {
                if more { AboutLinks::Abort } else { AboutLinks::Follow }
            },
        ));
        if kind != "added.furl" {
            fails(make(ask), Errc::Cancelled, kind);
            assert!(load(&archive) == before, "{kind}");
        }
    }
}
/// All files that can be reached from a folder without going to something that is `left_out` by its name, as they are really called. `told`: what is missing, and somebody has been told.
fn all_behind(folder: &Path, left_out: &str, told: &[Skipped]) -> BTreeSet<PathBuf> {
    let real = |x: &Skipped| fs::canonicalize(x.path.parent().unwrap()).unwrap().join(x.path.file_name().unwrap());
    let links: BTreeSet<_> = told.iter().map(real).collect();
    let places: BTreeSet<_> = told.iter().filter_map(|x| fs::canonicalize(&x.path).ok()).collect();
    let (mut open, mut seen, mut all) = (vec![fs::canonicalize(folder).unwrap()], BTreeSet::new(), BTreeSet::new());
    while let Some(at) = open.pop() {
        if !seen.insert(at.clone()) {
            continue;
        }
        for path in entries_of(&at, left_out) {
            match fs::canonicalize(&path) {
                Err(_) => assert!(links.contains(&path), "nobody says that {} leads to nothing", path.display()),
                Ok(there) if !there.is_dir() => _ = all.insert(there),
                Ok(there) if !places.contains(&there) => open.push(there),
                Ok(_) => {}
            }
        }
    }
    all
}
fn real(path: &Path) -> Option<PathBuf> {
    fs::canonicalize(path).ok()
}
/// The link itself, not what it leads to.
fn real_link(path: &Path) -> PathBuf {
    real(path.parent().unwrap()).unwrap().join(path.file_name().unwrap())
}
fn entries_of(folder: &Path, left_out: &str) -> Vec<PathBuf> {
    let all = fs::read_dir(folder).unwrap().map(|e| e.unwrap().path());
    all.filter(|path| path.file_name().unwrap() != left_out).collect()
}
/// All files that can be reached without leaving the inputs, except to where somebody has agreed to go, and all links that lead out of these, also those to nothing, as they are really called. What is
/// `left_out` by its name, and everything in there, is outside as well.
fn all_inside(inputs: &[Input], left_out: &str, agreed: &BTreeSet<PathBuf>) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
    let named = inputs.iter().filter(|x| x.source.file_name().unwrap() != left_out);
    let roots: Vec<PathBuf> = named.filter_map(|x| real(&x.source)).collect();
    let has = |root: &Path, to: &Path| to.strip_prefix(root).is_ok_and(|rest| rest.iter().all(|x| x != left_out));
    let (mut open, mut seen) = (roots.clone(), BTreeSet::new());
    let (mut files, mut out) = (BTreeSet::new(), BTreeSet::new());
    while let Some(at) = open.pop() {
        if !seen.insert(at.clone()) {
            continue;
        }
        if at.is_file() {
            files.insert(at);
            continue;
        }
        for path in entries_of(&at, left_out) {
            match real(&path) {
                Some(to) if roots.iter().chain(agreed).any(|root| has(root, &to)) => open.push(to),
                _ => _ = out.insert(path),
            }
        }
    }
    (files, out)
}
/// Links at random, inside and outside, in circles, across and to nothing: it comes to an end, every file is what stands under its name on the disk, and
/// nothing is missing that nobody is told about.
#[test]
fn links_at_random() {
    let _alone = alone();
    let mut c = Content::new("random-links");
    for round in 0..or_long(12, 100) {
        let s = Scratch::new("random-links");
        let (root, mut folders, mut all) = (s.join("in"), vec![s.join("in"), s.join("far")], Vec::new());
        for i in 0..c.rng.below(12) + 2 {
            let folder = folders[c.rng.below(folders.len())].join(format!("d{i}"));
            folders.push(folder);
        }
        for (i, folder) in folders.iter().enumerate() {
            save(folder.join("own"), format!("of folder {i} in round {round}"));
            all.push(folder.join("own"));
        }
        if HAS_LINKS || !link_to(&all[0], &root.join("first")) {
            return println!("Links go into archives as links here, or nobody may make any");
        }
        for i in 0..c.rng.below(40) {
            let link = folders[c.rng.below(folders.len())].join(format!("l{i}"));
            let made = match c.rng.below(6) {
                0 => link_to(&all[c.rng.below(all.len())], &link),
                1 => junction_to(&folders[c.rng.below(folders.len())], &link),
                2 => link_to_nothing(&s, c.rng.one_in(2), &link),
                _ => link_to(&folders[c.rng.below(folders.len())], &link),
            };
            assert!(made);
        }
        let inputs = if c.rng.one_in(3) { inputs_in(&root) } else { vec![input(&root, "")] };
        // a folder that is left out by its name, with all that is in there, and now and then one of the inputs
        let left_out = *c.rng.pick(&["", "", "d0", "d1", "d2"]);
        let beside = if inputs.len() == 1 && inputs[0].source == root { s.path() } else { &root };
        let look_at = |archive: &Path, stats: &Stats| {
            assert!(stats.files < 20_000, "round {round}: {} files", stats.files);
            let (to, options) = (s.fresh(), ExtractOptions { threads: 2, ..Default::default() });
            good(open_with(archive, "").and_then(|a| a.extract(&[], &to, &options, NO_PROGRESS, &never())), "extract");
            let mut packed = BTreeSet::new();
            for (name, data) in files_in(&to) {
                assert!(load(beside.join(&name)) == data, "round {round}: {name}");
                packed.insert(data);
            }
            for path in all_behind(&root, left_out, &stats.skipped) {
                let what = path.display();
                assert!(packed.contains(&load(&path)), "round {round}: {what} is missing, and nobody says so");
            }
        };
        // a few are enough for so little, and no number of them may change anything
        let exclude = if left_out.is_empty() { vec![] } else { vec![left_out.to_string()] };
        let with = |threads| CreateOptions { threads, exclude: exclude.clone(), ..Fast.options() };
        let archive = s.join("a.furl");
        let stats = good(make(&archive, &inputs, &with(1)), "pack");
        look_at(&archive, &stats);
        let again = good(make(s.join("b.furl"), &inputs, &with(5)), "pack again");
        assert!(contents_of(&archive) == contents_of(&s.join("b.furl")), "round {round}: not the same every time");
        assert_eq!(stats.skipped.len(), again.skipped.len());
        // Without links that lead outside: nothing is there that lies elsewhere, everything else is, and each of them is named, once.
        let stay = |threads| CreateOptions { links_outside: LinksOutside::LeaveOut, ..with(threads) };
        let stats = good(make(&archive, &inputs, &stay(1)), "stay inside");
        let again = good(make(s.join("b.furl"), &inputs, &stay(5)), "stay inside again");
        assert!(contents_of(&archive) == contents_of(&s.join("b.furl")), "round {round}: not the same every time");
        assert_eq!(stats.links_outside, again.links_outside, "round {round}");
        let to = s.fresh();
        good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), "extract");
        let packed: BTreeSet<_> = files_in(&to).keys().map(|name| real(&beside.join(name)).unwrap()).collect();
        let (there, out) = all_inside(&inputs, left_out, &BTreeSet::new());
        assert!(packed == there, "round {round}: {:?} in the archive, but {:?} on the disk", packed, there);
        let named: Vec<_> = stats.links_outside.iter().map(|x| real_link(&x.path)).collect();
        assert_eq!(named.len(), named.iter().collect::<BTreeSet<_>>().len(), "round {round}: some come twice");
        assert_eq!(named.into_iter().collect::<BTreeSet<_>>(), out, "round {round}");
        // Whoever is asked: nothing is in the archive that lies elsewhere and was not shown, and nothing is missing that somebody has agreed to and is not told about.
        for last in [AboutLinks::Follow, AboutLinks::LeaveOut] {
            let what = format!("round {round}, in the end {last:?}");
            let shown = Arc::new(Mutex::new(Vec::new()));
            let asked = shown.clone();
            let ask = LinksOutside::Ask(Arc::new(move |links: &[LinkOutside], more| {
                asked.lock().unwrap().push((more, links.iter().map(|x| real(&x.to).unwrap()).collect::<Vec<_>>()));
                if more { last } else { AboutLinks::Follow }
            }));
            let stats = good(make(&archive, &inputs, &CreateOptions { links_outside: ask, ..with(3) }), &what);
            let mut agreed = BTreeSet::new();
            for (i, (more, places)) in shown.lock().unwrap().iter().enumerate() {
                assert!(*more == (i == 1) && i < 2 && !places.is_empty(), "{what}: question {i}");
                let is_open = |rest: &Path| rest.iter().all(|x| x != left_out);
                let known = |to: &Path| agreed.iter().any(|x: &PathBuf| to.strip_prefix(x).is_ok_and(is_open));
                assert!(!more || places.iter().all(|to| !known(to)), "{what}: asked again about what is known");
                if !more || last == AboutLinks::Follow {
                    agreed.extend(places.iter().cloned());
                }
            }
            let to = s.fresh();
            good(open_with(&archive, "").and_then(|a| a.extract_all(&to)), &what);
            let packed: BTreeSet<_> = files_in(&to).keys().map(|name| real(&beside.join(name)).unwrap()).collect();
            let (there, _) = all_inside(&inputs, left_out, &agreed);
            let strange: Vec<_> = packed.difference(&there).collect();
            assert!(strange.is_empty(), "{what}: nobody has agreed to {strange:?}");
            let told: Vec<_> = stats.skipped.iter().filter_map(|x| real(&x.path)).collect();
            let missing = there.difference(&packed).find(|x| !told.iter().any(|to| x.starts_with(to)));
            assert_eq!(missing, None, "{what}: it is missing, and nobody says so");
            if last == AboutLinks::Follow {
                good(make(s.join("b.furl"), &inputs, &with(2)), &what);
                assert!(contents_of(&archive) == contents_of(&s.join("b.furl")), "{what}: not as without questions");
            }
        }
        // What changes behind a link is noticed. Links that have never led anywhere are nothing that anybody misses, unless they are named.
        let versions = s.join("v.furl");
        for _ in 0..3 {
            let stats = good(snapshot(&versions, &inputs, &with(3), NO_PROGRESS, &never()), "a version");
            look_at(&versions, &stats);
            assert!(
                stats.stale.is_none() || inputs.iter().any(|x| stats.stale.as_ref() == Some(&x.source)),
                "round {round}"
            );
            for _ in 0..c.rng.below(4) {
                save(&all[c.rng.below(all.len())], format!("changed to {} in round {round}", c.rng.number()));
            }
        }
    }
}
/// What is left out by its name does not come in through a link either, unless somebody wants what lies outside.
#[test]
fn links_to_what_is_left_out() {
    let _alone = alone();
    let s = Scratch::new("omitted-links");
    ["in/own", "in/omitted/deep/secret", "omitted/letter", "in/x.tmp"].iter().for_each(|name| save(s.join(name), name));
    if HAS_LINKS || !link_to(&s.join("in/omitted/deep/secret"), &s.join("in/note")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    for (link, there) in
        [("in/all", "in/omitted"), ("in/there", "omitted"), ("in/one", "omitted/letter"), ("in/y", "in/x.tmp")]
    {
        assert!(link_to(&s.join(there), &s.join(link)), "{link}");
    }
    // somebody has named both folders, and then left one of them out
    let inputs = [s.join("in").into(), s.join("omitted").into()];
    for kind in ["a.furl", "a.zip", "versions.furl"] {
        for (links_outside, count, told) in [(LinksOutside::LeaveOut, 1, 5), (LinksOutside::Follow, 6, 5)] {
            let what = format!("{kind}, {links_outside:?}");
            let exclude = ["omitted", "*.tmp"].map(String::from).to_vec();
            let options = CreateOptions { links_outside, exclude, ..Fast.options() };
            let r = match kind {
                "versions.furl" => snapshot(&s.join(kind), &inputs, &options, NO_PROGRESS, &never()),
                _ => make(s.join(kind), &inputs, &options),
            };
            let r = good(r, &what);
            assert_eq!((r.files, r.links_outside.len(), r.skipped.len()), (count, told, 0), "{what}");
            let to = s.fresh();
            good(open_with(s.join(kind), "").and_then(|a| a.extract_all(&to)), &what);
            let names: Vec<_> = files_in(&to).into_keys().collect();
            let all = ["in/all/deep/secret", "in/note", "in/one", "in/own", "in/there/letter", "in/y"];
            assert_eq!(names, if count == 1 { &all[3..4] } else { &all[..] }, "{what}");
        }
    }
}
/// An archive never has itself in it, whatever it is called where it was found.
#[test]
fn links_to_the_archive_itself() {
    let _alone = alone();
    for disk in [Disk::AsItIs, Disk::Poor] {
        pretend(disk);
        the_archive_in_itself(disk);
        pretend(Disk::AsItIs);
    }
}
fn the_archive_in_itself(disk: Disk) {
    let s = Scratch::new("in-itself");
    let folder = s.join("in");
    save(folder.join("own"), "own");
    save(folder.join("empty"), "");
    let names = |archive: &Path, what: &str| {
        let to = s.fresh();
        good(open_with(archive, "").and_then(|a| a.extract_all(&to)), what);
        files_in(&to)
    };
    // One that keeps versions is changed where it lies, so all of its names lead to it. A new one takes the place of the old one, whose other names are ordinary files from then on.
    for (kind, stays) in [("v.furl", true), ("a.furl", false), ("a.zip", false)] {
        if kind == "a.zip" && !with_library() {
            continue;
        }
        let archive = folder.join(kind);
        let again = |what: &str| {
            let r = match stays {
                true => snapshot(&archive, &[folder.clone().into()], &Fast.options(), NO_PROGRESS, &never()),
                false => make(&archive, &[folder.clone().into()], &Fast.options()),
            };
            assert!(good(r, what).skipped.is_empty(), "{what}");
            names(&archive, what)
        };
        let want = files([("in/own", "own"), ("in/empty", "")]);
        same_files(&again(kind), &want, kind);
        same_files(&again(kind), &want, &format!("{kind}, once more"));
        let before = load(&archive);
        fs::hard_link(&archive, folder.join("another name")).unwrap();
        for _ in 0..2 {
            let mut want = want.clone();
            // without numbers nobody can tell that it is the same file
            if cfg!(windows) && disk == Disk::Poor && stays {
                break;
            }
            if !stays {
                want.insert("in/another name".into(), before.clone());
            }
            same_files(&again(kind), &want, &format!("{kind} with another name"));
        }
        fs::remove_file(folder.join("another name")).unwrap();
        // links with other names, to the file and to its folder
        if HAS_LINKS || !link_to(&archive, &folder.join("latest")) {
            println!("Links go into archives as links here, or nobody may make any");
        } else {
            fs::create_dir(s.join("beside")).unwrap();
            assert!(link_to(&folder, &s.join("beside/way")) && link_to(&s.join("beside"), &folder.join("beside")));
            same_files(&again(kind), &want, &format!("{kind} with links to it"));
            fs::remove_file(folder.join("latest")).unwrap();
            fs::remove_dir(folder.join("beside")).unwrap();
            remove_all(&s.join("beside")).unwrap();
        }
        fs::remove_file(&archive).unwrap();
    }
    // An ordinary archive that begins to keep versions makes room for a new file as well: its other name leads to the old one from then on, and that is in every version. Afterwards it is changed where it lies.
    let archive = folder.join("a.furl");
    good(make(&archive, &[folder.join("own").into()], &Fast.options()), "an ordinary archive");
    let ordinary = load(&archive);
    fs::hard_link(&archive, folder.join("another name")).unwrap();
    for round in 0..3 {
        let what = format!("{disk:?}, it begins to keep versions, round {round}");
        let r = snapshot(&archive, &[folder.clone().into()], &Fast.options(), NO_PROGRESS, &never());
        assert!(good(r, &what).skipped.is_empty(), "{what}");
        assert!(load(folder.join("another name")) == ordinary, "{what}");
        let want = files([("in/own", &b"own"[..]), ("in/empty", b""), ("in/another name", &ordinary)]);
        same_files(&names(&archive, &what), &want, &what);
    }
    fs::remove_file(folder.join("another name")).unwrap();
    fs::remove_file(&archive).unwrap();
    // A link in the place of the archive gives way to it. What it leads to does not.
    if HAS_LINKS || !link_to(&s.join("far/old"), &folder.join("a.furl")) {
        return;
    }
    save(s.join("far/old"), "something old");
    good(make(folder.join("a.furl"), &[folder.clone().into(), s.join("far").into()], &Fast.options()), "a link");
    let want = files([("in/own", "own"), ("in/empty", ""), ("far/old", "something old")]);
    same_files(&names(&folder.join("a.furl"), "a link"), &want, "a link in its place");
    assert!(load(s.join("far/old")) == b"something old");
}
fn link_to_nothing(s: &Scratch, folder: bool, link: &Path) -> bool {
    let gone = s.join("gone");
    if folder {
        fs::create_dir(&gone).unwrap()
    } else {
        save(&gone, "")
    }
    let made = link_to(&gone, link);
    if folder { fs::remove_dir(&gone) } else { fs::remove_file(&gone) }.unwrap();
    made
}
/// Windows has some in every profile that lead old programs to the new places. Nobody has to be told of them.
#[test]
fn links_for_old_programs() {
    let _alone = alone();
    let s = Scratch::new("old-links");
    let folder = s.join("in");
    save(folder.join("Documents/file"), "contents");
    if HAS_LINKS {
        return println!("There are none here");
    }
    assert!(junction_to(&folder.join("Documents"), &folder.join("My Documents")));
    let count = |what: &str| {
        let stats = good(make(s.join("a.furl"), &[input(&folder, "in")], &Fast.options()), what);
        assert!(stats.skipped.is_empty(), "{what}");
        (stats.files, stats.folders)
    };
    assert_eq!(count("an ordinary junction"), (2, 3));
    hide_link(&folder.join("My Documents"));
    assert_eq!(count("one of Windows"), (1, 3));
}
/// Projects of many parts that all have links to each other have more ways through them than there are atoms.
#[test]
fn links_to_each_other() {
    let _alone = alone();
    const PARTS: usize = 25;
    let s = Scratch::new("each-other");
    let part = |i: usize| s.join("project").join(format!("part {i}"));
    for i in 0..PARTS {
        save(part(i).join("code"), format!("of part {i}"));
    }
    if HAS_LINKS || !link_to(&part(1), &part(0).join("needs 1")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    for (i, k) in (0..PARTS).flat_map(|i| (0..PARTS).map(move |k| (i, k))) {
        assert!(i == k || (i, k) == (0, 1) || link_to(&part(k), &part(i).join(format!("needs {k}"))));
    }
    let start = Instant::now();
    // all of it: every link once
    let stats = good(make(s.join("all.furl"), &[input(s.join("project"), "")], &Fast.options()), "all");
    assert_eq!((stats.files as usize, stats.skipped.len()), (PARTS * PARTS, 0));
    // one part alone: every other one is there
    let stats = good(make(s.join("one.furl"), &[input(part(0), "")], &Fast.options()), "one");
    assert_eq!((stats.files as usize, stats.skipped.len()), (PARTS, 0));
    assert!(start.elapsed() < Duration::from_secs(60));
}

/// Waits until the processors have nothing to do for this program any more. How long that took.
fn stands_still() -> Duration {
    let start = Instant::now();
    loop {
        let (before, since) = (busy_time(), start.elapsed());
        std::thread::sleep(Duration::from_millis(60));
        if busy_time() - before < Duration::from_millis(10) {
            return since;
        }
        assert!(since < Duration::from_secs(20), "it goes on, although it is paused");
    }
}
/// What comes out does not depend on pauses, wherever they fall.
#[test]
fn pausing() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("pause"), Content::new("pause"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for (i, &kind) in Kind::ALL.iter().enumerate() {
        save(folder.join(format!("f{i}")), c.make(kind, or_long(1_500_000, 12_000_000)));
    }
    let code = c.make(Kind::Code, 2_000_000);
    save(folder.join("f.gz"), Wrap::Gzip.around(&Packer::usual(1).pack(&code, &mut c.rng), &code, &mut c.rng));
    save(folder.join("photo.jpg"), photo(&mut c.rng));
    let (inputs, all) = (inputs_in(&folder), files_in(&folder));
    let _small = SmallGroups::of(4);
    for way in WAYS {
        let options = way.options();
        good(pack(&archive, &folder, &options), "create");
        let before = contents_of(&archive);
        let (r, pauses) = with_pauses(|stop| create(&archive, &inputs, &options, NO_PROGRESS, stop));
        good(r, "create with pauses");
        assert!(pauses != 0 && contents_of(&archive) == before, "{way:?}: {pauses} pauses have changed the archive");
        let (a, to) = (good(open_with(&archive, ""), "open"), s.fresh());
        good(with_pauses(|stop| a.test(NO_PROGRESS, stop)).0, "test with pauses");
        let extract = |stop: &StopToken| a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, stop);
        good(with_pauses(extract).0, "extract with pauses");
        same_files(&files_in(&to), &all, "extracted with pauses");
    }
}
/// Nobody works meanwhile, the clock stands, and it can be cancelled.
#[test]
fn a_long_pause() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("long-pause"), Content::new("long-pause"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    for i in 0..8 {
        save(folder.join(format!("f{i}")), c.make(if i % 2 == 0 { Kind::Text } else { Kind::Code }, 12_000_000));
    }
    // the one whose steps take longest
    let options = Ultra.options();
    good(pack(&archive, &folder, &options), "create");
    let inputs = inputs_in(&folder);
    for cancel in [false, true] {
        let before = (contents_of(&archive), load(&archive));
        let (stop, seen, over) = (StopToken::new(), Mutex::new(Progress::default()), AtomicBool::new(false));
        let watch = |p: &Progress| *seen.lock().unwrap() = p.clone();
        let begun = Instant::now();
        let (r, asleep) = std::thread::scope(|scope| {
            let job = scope.spawn(|| {
                let r = create(&archive, &inputs, &options, Some(&watch), &stop);
                over.store(true, Relaxed);
                r
            });
            let _let_go = LetGo(&stop);
            while !matches!(seen.lock().unwrap().phase, Phase::Compressing) {
                std::thread::sleep(Duration::from_millis(1));
            }
            stop.pause();
            let pause = Instant::now();
            stands_still();
            std::thread::sleep(Duration::from_millis(250)); // the news come less often now
            let first = seen.lock().unwrap().clone();
            std::thread::sleep(Duration::from_millis(500));
            let second = seen.lock().unwrap().clone();
            assert!(stop.paused() && !stop.cancelled() && !over.load(Relaxed), "it was over before the pause");
            assert_eq!((first.bytes_done, first.seconds), (second.bytes_done, second.seconds), "the clock stands");
            let asleep = pause.elapsed();
            if cancel {
                stop.stop()
            } else {
                stop.resume()
            }
            let r = job.join().unwrap();
            assert!(!cancel || pause.elapsed() - asleep < Duration::from_secs(10), "it can be cancelled at any time");
            (r, asleep)
        });
        assert!(!stop.paused());
        if cancel {
            fails(r, Errc::Cancelled, "cancelled during a pause");
        } else {
            let worked = Duration::from_secs_f64(good(r, "create").seconds);
            assert!(worked <= begun.elapsed() - asleep, "{worked:?} of work, {asleep:?} of sleep");
        }
        assert!(contents_of(&archive) == before.0 && (!cancel || load(&archive) == before.1), "it is as it was");
        assert_eq!(fs::read_dir(s.path()).unwrap().count(), 2, "nothing else stays");
    }
    // paused before it has begun, and no pause for what has been cancelled
    let stop = StopToken::new();
    stop.pause();
    std::thread::scope(|scope| {
        let job = scope.spawn(|| create(&archive, &inputs, &Fast.options(), NO_PROGRESS, &stop));
        let _let_go = LetGo(&stop);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!job.is_finished());
        stop.resume();
        assert!(good(job.join().unwrap(), "create").seconds > 0.0);
    });
    stop.stop();
    stop.pause();
    assert!(!stop.paused() && stop.stopped());
}

#[test]
fn files_that_are_there_already() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("conflicts"), Content::new("conflicts"));
    let (ours, theirs) = (c.make(Kind::Text, 1000), c.make(Kind::Text, 2000));
    save(s.join("in/a.txt"), &ours);
    save(s.join("in/b.txt"), &ours);
    good(pack(s.join("a.furl"), &s.join("in"), &Balanced.options()), "create");
    let a = good(open_with(s.join("a.furl"), ""), "open");
    for choice in [Conflict::Replace, Conflict::Skip, Conflict::Rename, Conflict::Abort] {
        let (to, asked) = (s.fresh(), AtomicU32::new(0));
        save(to.join("a.txt"), &theirs);
        let ask = |i: &ConflictInfo| {
            asked.fetch_add(1, Relaxed);
            assert_eq!((i.existing_size, i.incoming.path.as_str()), (2000, "a.txt"));
            choice
        };
        let options = ExtractOptions { on_conflict: Some(&ask), ..Default::default() };
        let r = a.extract(&[], &to, &options, NO_PROGRESS, &never());
        assert_eq!(asked.load(Relaxed), 1, "asked once");
        if choice == Conflict::Abort {
            fails(r, Errc::Cancelled, "abort");
            assert!(load(to.join("a.txt")) == theirs, "abort leaves the file");
            continue;
        }
        good(r, "extract");
        let files = files_in(&to);
        assert!(files["b.txt"] == ours, "the other file");
        assert!(files["a.txt"] == if choice == Conflict::Replace { &ours[..] } else { &theirs });
        assert_eq!(files.len(), if choice == Conflict::Rename { 3 } else { 2 });
    }
}

/// While somebody thinks about an answer, another program changes a file that was the same as in the archive. That one is not lost, and not taken for the one in the archive, even if that is empty and there is nothing to be read.
#[test]
fn files_that_change_during_a_question() {
    let _alone = alone();
    let s = Scratch::new("during-a-question");
    for original in ["", "abc"] {
        let folder = s.fresh();
        save(folder.join("a"), "from the archive");
        save(folder.join("b"), original);
        good(pack(s.join("a.furl"), &folder, &Balanced.options()), "create");
        let a = good(open_with(s.join("a.furl"), ""), "open");
        for (answer, now) in [
            (Conflict::Replace, None),
            (Conflict::Replace, Some("new data")),
            (Conflict::Skip, Some("new data")),
            (Conflict::Rename, Some("new data")),
            (Conflict::Replace, Some(original)),
        ] {
            let what = format!("{original:?}, then {now:?}, {answer:?}");
            let (to, asked) = (s.fresh(), Mutex::new(Vec::new()));
            save(to.join("a"), "old");
            save(to.join("b"), original);
            let ask = |i: &ConflictInfo| {
                asked.lock().unwrap().push(i.incoming.path.clone());
                if i.incoming.path == "b" {
                    return answer;
                }
                match now {
                    Some(now) => save(to.join("b"), now),
                    None => fs::remove_file(to.join("b")).unwrap(),
                }
                Conflict::Replace
            };
            let options = ExtractOptions { on_conflict: Some(&ask), ..Default::default() };
            let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            let is_other = now.is_some_and(|now| now != original);
            assert_eq!(asked.into_inner().unwrap(), if is_other { &["a", "b"][..] } else { &["a"] }, "{what}");
            let mut want = files([("a", "from the archive"), ("b", original)]);
            match answer {
                Conflict::Skip => _ = want.insert("b".into(), b"new data".to_vec()),
                Conflict::Rename => {
                    want.insert("b".into(), b"new data".to_vec());
                    want.insert("b (2)".into(), original.into());
                }
                _ => {}
            }
            assert!(files_in(&to) == want, "{what}: {:?}", files_in(&to));
            assert_eq!(r.unchanged, u32::from(now == Some(original)), "{what}");
        }
    }
}

/// Files with the same contents stay where they are: nobody is asked about them, and nothing is written but their time. That goes for Furl's own archives; others do not say enough about contents.
#[test]
fn files_that_are_the_same_already() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("the-same"), Content::new("the-same"));
    let folder = s.join("in");
    // one that ends within a leaf of the checksums, one that ends with it, small ones and an empty one
    save(folder.join("large.bin"), c.make(Kind::Random, 2_500_000));
    save(folder.join("deep/even.bin"), c.make(Kind::Random, 1 << 20));
    save(folder.join("deep/text.txt"), c.make(Kind::Text, 3000));
    save(folder.join("empty.txt"), "");
    save(folder.join("touched.txt"), "touched");
    save(folder.join("changed.txt"), "0123456789");
    save(folder.join("end.bin"), c.make(Kind::Random, 1_100_000));
    save(folder.join("longer.txt"), "longer");
    save(folder.join("gone.txt"), "gone");
    // these will have the size and the date of the ones in the archive, and other contents
    save(folder.join("sly.txt"), "9876543210");
    save(folder.join("sly.bin"), c.make(Kind::Random, 1_300_000));
    let wanted = files_in(&folder);
    let time_of = |p: &Path| fs::metadata(p).unwrap().modified().unwrap();
    let times: BTreeMap<String, SystemTime> = wanted.keys().map(|n| (n.clone(), time_of(&folder.join(n)))).collect();
    let other = ["changed.txt", "end.bin", "longer.txt", "sly.bin", "sly.txt"];
    for name in ["a.furl", "a.zip"] {
        good(pack(s.join(name), &folder, &Fast.options()), name);
        let a = good(open_with(s.join(name), ""), name);
        for (compare, asks) in [(true, true), (false, true), (true, false)] {
            let what = format!("{name}, compare {compare}, asks {asks}");
            let to = s.fresh();
            for (name, content) in &wanted {
                save(to.join(name), content);
                fs::File::options().write(true).open(to.join(name)).unwrap().set_modified(times[name]).unwrap();
            }
            save(to.join("changed.txt"), "012345678x");
            let mut end = wanted["end.bin"].clone();
            *end.last_mut().unwrap() ^= 1;
            save(to.join("end.bin"), end);
            save(to.join("longer.txt"), "longer than before");
            for name in ["sly.txt", "sly.bin"] {
                let mut data = wanted[name].clone();
                *data.last_mut().unwrap() ^= 1;
                save(to.join(name), data);
                fs::File::options().write(true).open(to.join(name)).unwrap().set_modified(times[name]).unwrap();
            }
            save(to.join("only here.txt"), "nobody touches this");
            fs::remove_file(to.join("gone.txt")).unwrap();
            let other_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
            fs::File::options().write(true).open(to.join("touched.txt")).unwrap().set_modified(other_time).unwrap();
            let which = |n: &str| furl_engine::archive::io::occupant(&to.join(n)).unwrap().which;
            let before: BTreeMap<&String, _> =
                wanted.keys().filter(|n| *n != "gone.txt").map(|n| (n, which(n))).collect();

            let asked = Mutex::new(BTreeSet::new());
            let ask = |i: &ConflictInfo| {
                assert!(asked.lock().unwrap().insert(i.incoming.path.clone()), "asked once");
                Conflict::Replace
            };
            let options =
                ExtractOptions { on_conflict: if asks { Some(&ask) } else { None }, compare, ..Default::default() };
            let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            let sees = compare && name == "a.furl";
            let asked = asked.into_inner().unwrap();
            let expected: BTreeSet<String> = match (asks, sees) {
                (false, _) => BTreeSet::new(),
                (true, true) => other.iter().map(|x| x.to_string()).collect(),
                (true, false) => before.keys().map(|n| n.to_string()).collect(),
            };
            assert_eq!(asked, expected, "{what}");
            let same = wanted.len() - other.len() - 1;
            assert_eq!((r.files, r.unchanged), (wanted.len() as u32, if sees { same as u32 } else { 0 }), "{what}");
            assert_eq!(r.bytes_in, wanted.values().map(|x| x.len() as u64).sum::<u64>(), "{what}");
            let mut files = files_in(&to);
            assert_eq!(files.remove("only here.txt").as_deref(), Some(&b"nobody touches this"[..]));
            assert!(files == wanted, "{what}: the contents");
            for (n, time) in &times {
                let off = time_of(&to.join(n)).duration_since(*time).unwrap_or_else(|e| e.duration());
                assert!(off < Duration::from_secs(3), "{what}: the time of {n}");
            }
            for (n, before) in before {
                let stayed = which(n) == before;
                assert_eq!(stayed, sees && !other.contains(&n.as_str()), "{what}: whether {n} was written again");
            }
        }
    }
}

/// The same size and checksum do not mean the same contents. A file that only looks like the one in the archive is replaced like any other, and somebody is asked about it.
#[test]
fn files_that_only_look_the_same() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("look-the-same"), Content::new("look-the-same"));
    let all = lookalikes(&mut c);
    let folder = s.join("in");
    all.iter().for_each(|x| save(folder.join(x.name), &x.first));
    save(folder.join("the same.bin"), c.make(Kind::Random, 2_500_000));
    save(folder.join("the same.txt"), "the same");
    save(folder.join("changed.txt"), "0123456789");
    save(folder.join("late.bin"), c.make(Kind::Random, 1_200_000));
    let wanted = files_in(&folder);
    let mut others = wanted.clone();
    all.iter().for_each(|x| _ = others.insert(x.name.into(), x.second.clone()));
    others.insert("changed.txt".into(), b"012345678x".into());
    let late = c.make(Kind::Random, 1_200_000);
    for way in [Fast, Balanced, Maximum] {
        good(pack(s.join("a.furl"), &folder, &way.options()), "pack");
        let a = good(open_with(s.join("a.furl"), ""), "open");
        for answer in [None, Some(Conflict::Replace), Some(Conflict::Skip), Some(Conflict::Rename)] {
            let what = format!("{way:?}, {answer:?}");
            let to = s.fresh();
            others.iter().for_each(|(name, data)| save(to.join(name), data));
            let asked = Mutex::new(Vec::new());
            let ask = |i: &ConflictInfo| {
                let mut asked = asked.lock().unwrap();
                if asked.is_empty() {
                    // Somebody else writes to one of them. It had been looked at already, and was the same.
                    save(to.join("late.bin"), &late);
                }
                asked.push(i.incoming.path.clone());
                answer.unwrap()
            };
            let on_conflict = answer.map(|_| &ask as &(dyn Fn(&ConflictInfo) -> Conflict + Sync));
            let options = ExtractOptions { on_conflict, ..Default::default() };
            let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
            // "late.bin" is only another one if somebody has been asked
            let same = 2 + u32::from(answer.is_none());
            let left_out = if answer == Some(Conflict::Skip) { wanted.len() as u32 - same } else { 0 };
            assert_eq!((r.files, r.unchanged), (wanted.len() as u32 - left_out, same), "{what}");

            let mut asked = asked.into_inner().unwrap();
            let count = asked.len();
            asked.sort();
            asked.dedup();
            let expected: Vec<&String> = wanted.keys().filter(|x| !x.starts_with("the same")).collect();
            assert_eq!(
                asked.iter().collect::<Vec<_>>(),
                if answer.is_some() { expected } else { Vec::new() },
                "{what}"
            );
            assert_eq!(count, asked.len(), "{what}: nobody is asked twice");

            let mut before = others.clone();
            before.insert("late.bin".into(), late.clone());
            let mut now = files_in(&to);
            match answer {
                None | Some(Conflict::Replace) => {}
                Some(Conflict::Skip) => {
                    same_files(&now, &before, &what);
                    continue;
                }
                _ => {
                    // both are there: the one from the archive has a number
                    for name in &asked {
                        let (front, end) = name.rsplit_once('.').unwrap();
                        let new = now.remove(&format!("{front} (2).{end}")).unwrap_or_else(|| panic!("{what}: {name}"));
                        let old = now.insert(name.clone(), new);
                        assert!(old.as_ref() == Some(&before[name]), "{what}: {name} was there before");
                    }
                }
            }
            same_files(&now, &wanted, &what);
        }
    }
    // If something in the archive is damaged, nobody can tell whether the file on the disk is the same. It stays as it is, and is named.
    good(pack(s.join("a.furl"), &folder, &Store.options()), "pack");
    let mut bad = load(s.join("a.furl"));
    let same = &wanted["the same.bin"];
    let at = bad.windows(64).position(|x| x == &same[2_000_000..2_000_064]).unwrap();
    bad[at..at + 64].fill(7);
    save(s.join("a.furl"), &bad);
    let to = s.fresh();
    wanted.iter().for_each(|(name, data)| save(to.join(name), data));
    let r = good(good(open_with(s.join("a.furl"), ""), "open").extract_all(&to), "a damaged archive");
    let named: Vec<_> = r.skipped.iter().map(|x| (x.path.clone(), x.reason.code)).collect();
    assert_eq!(named, [(to.join("the same.bin"), Errc::Corrupt)]);
    assert_eq!((r.files, r.unchanged), (wanted.len() as u32 - 1, wanted.len() as u32 - 1));
    same_files(&files_in(&to), &wanted, "a damaged archive");
}

/// Another job makes files where this one is about to, when it has looked already and found nothing. Nobody has said that these may go, so whoever decides is asked about them as well. The question about the last
/// file is where the other job comes in: by then the others have been looked at, and nothing has been written.
#[test]
fn files_that_come_after_a_look() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("come-later"), Content::new("come-later"));
    let folder = s.join("in");
    save(folder.join("empty.txt"), "");
    save(folder.join("large.bin"), c.make(Kind::Random, 3_000_000));
    save(folder.join("small.txt"), "small");
    save(folder.join("w.txt"), "w");
    save(folder.join("z.txt"), "z");
    let new = files_in(&folder);
    let late = ["empty.txt", "large.bin", "small.txt"];
    for name in names_of_kinds() {
        good(pack(s.join(name), &folder, &Fast.options()), name);
        let a = good(open_with(s.join(name), ""), name);
        for choice in [Conflict::Skip, Conflict::Rename, Conflict::Replace, Conflict::Abort] {
            let (what, to, asked) = (format!("{name}, {choice:?}"), s.fresh(), Mutex::new(Vec::new()));
            save(to.join("w.txt"), "mine");
            save(to.join("z.txt"), "mine");
            let ask = |i: &ConflictInfo| {
                asked.lock().unwrap().push(i.incoming.path.clone());
                match &i.incoming.path[..] {
                    "w.txt" => return Conflict::Rename,
                    "z.txt" => {}
                    _ => {
                        assert_eq!(i.existing_size, 6, "{what}");
                        return choice;
                    }
                }
                late.iter().for_each(|name| save(to.join(name), "theirs"));
                // the first number that is free, and the next one
                save(to.join("w (2).txt"), "theirs");
                save(to.join("w (3).txt"), "theirs");
                Conflict::Skip
            };
            let options = ExtractOptions { on_conflict: Some(&ask), ..Default::default() };
            let r = a.extract(&[], &to, &options, NO_PROGRESS, &never());
            let mut asked = asked.into_inner().unwrap();
            let mut expected = files(["w.txt", "z.txt"].map(|name| (name, "mine")));
            expected.extend(files(late.iter().chain(&["w (2).txt", "w (3).txt"]).map(|name| (name, "theirs"))));
            if choice == Conflict::Abort {
                fails(r, Errc::Cancelled, &what);
                assert_eq!(asked.len(), 3, "{what}: nobody is asked again after that");
                let mut there = files_in(&to);
                there.remove("w (4).txt"); // it may have been complete already
                same_files(&there, &expected, &what);
                continue;
            }
            let r = good(r, &what);
            asked.sort();
            assert!(asked.iter().eq(new.keys()), "{what}: {asked:?}");
            expected.insert("w (4).txt".into(), b"w".to_vec());
            for name in late {
                match choice {
                    Conflict::Rename => expected.insert(name.replace('.', " (2)."), new[name].clone()),
                    Conflict::Replace => expected.insert(name.into(), new[name].clone()),
                    _ => None,
                };
            }
            same_files(&files_in(&to), &expected, &what);
            assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
            assert_eq!(r.files, if choice == Conflict::Skip { 1 } else { 4 }, "{what}");
            remove_all(&to).unwrap();
        }
    }
}

/// Somebody says what is to become of a file that is there already. That goes for this file, and not for another one that has its name when it is about to be replaced. And who wants nothing does not get
/// it because there is room for it by now. What is counted in the end is what has been written.
#[test]
fn an_answer_is_about_one_file() {
    let _alone = alone();
    let s = Scratch::new("one-answer");
    let folder = s.join("in");
    let new = files(["a", "c", "z"].map(|name| (format!("{name}.txt"), format!("the new {name}"))));
    new.iter().for_each(|(name, data)| save(folder.join(name), data));
    /// What happens to a.txt after somebody has answered.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Then {
        AnotherFile,
        OtherContents,
        Gone,
    }
    for name in names_of_kinds() {
        good(pack(s.join(name), &folder, &Fast.options()), name);
        let a = good(open_with(s.join(name), ""), name);
        for then in [Then::AnotherFile, Then::OtherContents, Then::Gone] {
            // the question about the last file, before anything is written, or one about a file that comes while others are written already, or wait for the end of the archive
            for late in [false, true] {
                for again in [Conflict::Skip, Conflict::Rename, Conflict::Replace] {
                    let (what, to) = (format!("{name}, {then:?}, late: {late}, then {again:?}"), s.fresh());
                    save(to.join("a.txt"), "the old a");
                    save(to.join("z.txt"), "mine");
                    let happens = || match then {
                        Then::AnotherFile => {
                            save(to.join("made beside it"), "another a");
                            fs::rename(to.join("made beside it"), to.join("a.txt")).unwrap();
                        }
                        Then::OtherContents => save(to.join("a.txt"), "changed since then"),
                        Then::Gone => fs::remove_file(to.join("a.txt")).unwrap(),
                    };
                    let (asked, before) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
                    let ask = |i: &ConflictInfo| match &i.incoming.path[..] {
                        "a.txt" if asked.fetch_add(1, Relaxed) == 0 => Conflict::Replace,
                        "a.txt" => again,
                        "z.txt" => {
                            if late {
                                save(to.join("c.txt"), "theirs")
                            } else {
                                happens()
                            }
                            Conflict::Skip
                        }
                        _ => {
                            // it may have been replaced already: then what happens now is no business of Furl's
                            before.lock().unwrap().push(load(to.join("a.txt")) == new["a.txt"]);
                            happens();
                            Conflict::Skip
                        }
                    };
                    let options = ExtractOptions { on_conflict: Some(&ask), threads: 1, ..Default::default() };
                    let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
                    let was_done = before.into_inner().unwrap().contains(&true);
                    let theirs = match then {
                        Then::AnotherFile => Some("another a"),
                        Then::OtherContents => Some("changed since then"),
                        Then::Gone => None,
                    };
                    let is_asked_again = theirs.is_some() && !was_done;
                    assert_eq!(asked.into_inner(), 1 + usize::from(is_asked_again), "{what}: questions");
                    let mut want = files([("z.txt", "mine"), ("c.txt", if late { "theirs" } else { "the new c" })]);
                    if let Some(theirs) = theirs {
                        want.insert("a.txt".into(), theirs.into());
                    }
                    match again {
                        _ if was_done => {}
                        Conflict::Rename if is_asked_again => _ = want.insert("a (2).txt".into(), new["a.txt"].clone()),
                        Conflict::Skip if is_asked_again => {}
                        _ => _ = want.insert("a.txt".into(), new["a.txt"].clone()),
                    }
                    same_files(&files_in(&to), &want, &what);
                    let written = u32::from(!late) + u32::from(!(is_asked_again && again == Conflict::Skip));
                    assert_eq!((r.files, r.bytes_in, r.skipped.len()), (written, 9 * u64::from(written), 0), "{what}");
                }
            }
        }
        // nothing is wanted, and then there is room for it
        let to = s.fresh();
        save(to.join("z.txt"), "mine");
        let ask = |i: &ConflictInfo| {
            match &i.incoming.path[..] {
                "z.txt" => save(to.join("a.txt"), "theirs"),
                _ => fs::rename(to.join("a.txt"), to.join("aside")).unwrap(),
            }
            Conflict::Skip
        };
        let options = ExtractOptions { on_conflict: Some(&ask), ..Default::default() };
        let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), name);
        same_files(&files_in(&to), &files([("aside", "theirs"), ("c.txt", "the new c"), ("z.txt", "mine")]), name);
        assert_eq!((r.files, r.bytes_in, r.skipped.len()), (1, 9, 0), "{name}");
    }
}
/// Kinds of archives that can be made here, by their names.
fn names_of_kinds() -> Vec<&'static str> {
    let all = ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz"];
    let is_there = |name: &&str| match *name {
        "a.7z" => with_7zip(),
        name => !name.contains(".tar") || with_library(),
    };
    all.into_iter().filter(is_there).collect()
}
/// Somebody has said that older files may be replaced. That does not mean that they may be gone when nothing comes of the new ones: the archive is
/// damaged, or somebody cancels. Up to 1.5.1 the old file was deleted first.
#[test]
fn older_files_stay_until_new_ones_are_complete() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("older"), Content::new("older"));
    let folder = s.join("in");
    save(folder.join("a.txt"), c.make(Kind::Text, 3000));
    save(folder.join("large.bin"), c.make(Kind::Random, 9_000_000));
    let new = files_in(&folder);
    let with_old = || {
        let to = s.fresh();
        new.keys().for_each(|name| save(to.join(name), "old"));
        set_attributes(&to.join("a.txt"), true, false);
        to
    };
    let old_or_new = |to: &Path, what: &str| {
        let there = files_in(to);
        assert!(there.keys().eq(new.keys()), "{what}: there is {:?}", there.keys());
        for (name, data) in &there {
            assert!(data == b"old" || *data == new[name], "{what}: {name} is neither the old one nor the new one");
        }
        there
    };
    for name in names_of_kinds() {
        good(pack(s.join(name), &folder, &at_level(Level::Store)), name);
        // if all is well they are replaced, also one that is read-only
        let to = with_old();
        good(good(open_with(s.join(name), ""), name).extract_all(&to), name);
        assert!(files_in(&to) == new, "{name}: not replaced");
        // a byte in the middle of the large one
        let mut bytes = load(s.join(name));
        let at = bytes.len() / 2;
        bytes[at] ^= 1;
        let bad = s.join(format!("bad {name}"));
        save(&bad, bytes);
        if name == "a.tar" {
            continue; // it has no checksums, so nobody can know
        }
        let (a, to) = (good(open_with(&bad, ""), name), with_old());
        let r = a.extract_all(&to);
        assert!(r.map_or(true, |r| !r.skipped.is_empty()), "{name}: nobody complains");
        let there = old_or_new(&to, &format!("{name}, damaged"));
        assert!(there["large.bin"] == b"old", "{name}: the old one is gone");
    }
    // cancelled as soon as something of the new ones is there, under another name
    save(folder.join("large.bin"), c.make(Kind::Random, 60_000_000));
    let new = files_in(&folder);
    for (name, password) in [("b.furl", ""), ("b.zip", ""), ("locked.furl", "secret"), ("locked.zip", "secret")] {
        let options = CreateOptions { password: password.into(), ..at_level(Level::Store) };
        good(pack(s.join(name), &folder, &options), name);
        let a = good(open_with(s.join(name), password), name);
        let mut cancelled = 0;
        for _ in 0..or_long(6, 60) {
            let (to, stop, over) = (s.fresh(), StopToken::new(), AtomicBool::new(false));
            new.keys().for_each(|name| save(to.join(name), "old"));
            let r = std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !over.load(Relaxed) {
                        if fs::read_dir(&to).unwrap().count() > new.len() {
                            return stop.stop();
                        }
                    }
                });
                let r = a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &stop);
                over.store(true, Relaxed);
                r
            });
            let there = files_in(&to);
            assert!(there.keys().eq(new.keys()), "{name}: there is {:?}", there.keys());
            assert!(there.iter().all(|(name, data)| data == b"old" || *data == new[name]), "{name}: cancelled");
            if let Err(e) = r {
                assert_eq!(e.code, Errc::Cancelled, "{name}");
                cancelled += 1;
            }
            remove_all(&to).unwrap();
        }
        assert!(cancelled != 0, "{name}: it was always too quick");
    }
}

/// Several that add something to the same archive at the same time, while others read it: every one that says it has worked is there in the end, and whoever reads sees all of one state.
#[test]
fn several_that_change_the_same() {
    let _alone = alone();
    let s = Scratch::new("same-time");
    save(s.join("in/first.txt"), "first");
    let count = or_long(4, 20);
    for name in names_of_kinds() {
        let archive = s.join(name);
        good(pack(&archive, &s.join("in"), &at_level(Level::Fast)), name);
        let (over, refused) = (AtomicBool::new(false), AtomicU32::new(0));
        let counts = std::thread::scope(|scope| {
            let adding: Vec<_> = (0..3)
                .map(|t| {
                    let (s, archive, refused) = (&s, &archive, &refused);
                    scope.spawn(move || {
                        // on a busy PC one can be done with all of it before the next one begins
                        let is_enough = |i| i >= count && (refused.load(Relaxed) != 0 || i >= 100 * count);
                        let mut i = 0;
                        while !is_enough(i) {
                            let new = format!("{t} {i}.txt");
                            save(s.join(&new), &new);
                            let add = UpdateRequest { add: vec![s.join(&new).into()], ..Default::default() };
                            while let Err(e) = change(archive, &add, &at_level(Level::Fast)) {
                                assert_eq!((e.code, e.os_code), (Errc::AccessDenied, IN_USE[0]), "{name}: {e}");
                                refused.fetch_add(1, Relaxed);
                            }
                            i += 1;
                        }
                        i
                    })
                })
                .collect();
            scope.spawn(|| {
                let mut most = 0;
                while !over.load(Relaxed) {
                    let a = good(open_with(&archive, ""), &format!("{name}: read meanwhile"));
                    let files = a.entries().len();
                    assert!(files > most || files == most.max(1), "{name}: there were {most}, and now {files}");
                    most = files;
                    good(a.whole(files - 1), &format!("{name}: read meanwhile"));
                }
            });
            let ends: Vec<_> = adding.into_iter().map(|t| t.join()).collect();
            over.store(true, Relaxed);
            assert!(ends.iter().all(|end| end.is_ok()), "{name}");
            ends.into_iter().map(|end| end.unwrap()).collect::<Vec<_>>()
        });
        let all = counts.into_iter().enumerate().flat_map(|(t, n)| (0..n).map(move |i| format!("{t} {i}.txt")));
        let mut want: Files = all.map(|name| (name.clone(), name.into_bytes())).collect();
        want.insert("first.txt".into(), b"first".to_vec());
        let to = s.fresh();
        good(good(open_with(&archive, ""), name).extract_all(&to), name);
        same_files(&files_in(&to), &want, name);
        assert!(refused.into_inner() != 0, "{name}: nobody came in anybody's way, so this says nothing");
    }
}

/// Not every disk can replace a file while somebody has it open, and not every one has locks: see `Disk`. Furl has the old archive open itself, so that nobody else changes it, and must not be
/// in its own way. `tools/disks.py` tries the same on such disks.
#[test]
fn where_no_open_file_is_replaced() {
    let _alone = alone();
    let s = Scratch::new("open-stays");
    let o = at_level(Level::Fast);
    save(s.join("in/first.txt"), "first");
    for (disk, name) in
        [Disk::Pool, Disk::Poor].into_iter().flat_map(|d| names_of_kinds().into_iter().map(move |x| (d, x)))
    {
        pretend(disk);
        let archive = s.join(name);
        _ = fs::remove_file(&archive);
        good(pack(&archive, &s.join("in"), &o), name);
        let add = |file: String| {
            save(s.join(&file), &file);
            change(&archive, &UpdateRequest { add: vec![s.join(&file).into()], ..Default::default() }, &o)
        };
        good(add("second.txt".into()), name);
        good(change(&archive, &UpdateRequest { remove: vec!["first.txt".into()], ..Default::default() }, &o), name);
        std::thread::scope(|scope| {
            for t in 0..3 {
                let add = &add;
                scope.spawn(move || {
                    for i in 0..3 {
                        // Somebody else can come in just when Furl lets go of it, and then it hears of that in the end.
                        while let Err(e) = add(format!("{t} {i}.txt")) {
                            let is_told =
                                e.os_code == IN_USE[0] || e.to_string().contains("changed while Furl was working");
                            assert!(is_told, "{name}: {e}");
                        }
                    }
                });
            }
        });
        let all = (0..3).flat_map(|t| (0..3).map(move |i| format!("{t} {i}.txt"))).chain(["second.txt".into()]);
        let want: Files = all.map(|name| (name.clone(), name.into_bytes())).collect();
        let to = s.fresh();
        good(good(open_with(&archive, ""), name).extract_all(&to), name);
        same_files(&files_in(&to), &want, name);
        if name.ends_with(".furl") {
            // from now on it keeps versions, for which it is made anew once
            let inputs = [Input::from(s.join("in/first.txt"))];
            good(snapshot(&archive, &inputs, &o, NO_PROGRESS, &never()), name);
            good(open_with(&archive, "").and_then(|a| a.check()), name);
        }
    }
    pretend(Disk::AsItIs);
}

/// Only one at a time holds an archive that is to be replaced, also where there are no locks, or for somebody who may not write to the file but replace it. That lasts until the new one is in place.
#[test]
fn only_one_holds_an_archive() {
    use furl_engine::archive::io::{NewFile, Original, There};
    let _alone = alone();
    let s = Scratch::new("one-holds");
    for disk in [Disk::AsItIs, Disk::Pool, Disk::Poor] {
        pretend(disk);
        let path = s.join(format!("{disk:?}.furl"));
        save(&path, "old");
        #[cfg(target_os = "linux")]
        fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o444)).unwrap();
        for round in 0..3 {
            let what = format!("{disk:?}, round {round}");
            let first = good(Original::hold(&path), &what);
            let second = Original::hold(&path).err();
            assert!(second.is_some_and(|e| e.os_code == IN_USE[0]), "{what}: two hold it");
            // who gives up lets go of it
            if round == 1 {
                drop(first);
                continue;
            }
            let new = good(NewFile::new(&path), &what);
            new.file().write_at(0, format!("new {round}").as_bytes()).unwrap();
            good(new.put_in_place(b"", There::IsStill(first)), &what);
            assert_eq!(load(&path), format!("new {round}").into_bytes(), "{what}");
        }
    }
    pretend(Disk::AsItIs);
}
/// Several make an archive of the same name at the same moment, each of something else. One of them has made it, and all others are told so.
#[test]
fn several_make_the_same_archive() {
    let _alone = alone();
    let s = Scratch::new("same-new");
    (0..6).for_each(|i| save(s.join(format!("{i}.txt")), format!("this is {i}")));
    let o = CreateOptions { only_new: true, threads: 1, ..at_level(Level::Fast) };
    for (disk, round) in [Disk::AsItIs, Disk::Poor].into_iter().flat_map(|d| (0..or_long(20, 300)).map(move |r| (d, r)))
    {
        pretend(disk);
        let archive = s.join(format!("{disk:?} {round}.furl"));
        let made: Vec<usize> = std::thread::scope(|scope| {
            let one = |i: usize| make(&archive, &[s.join(format!("{i}.txt")).into()], &o);
            let all: Vec<_> = (0..6).map(|i| scope.spawn(move || (i, one(i)))).collect();
            let done = all.into_iter().map(|x| x.join().unwrap());
            done.filter_map(|(i, r)| match r {
                Ok(_) => Some(i),
                Err(e) => {
                    assert!(
                        e.to_string().contains("changed while Furl was working") || e.code == Errc::AlreadyExists,
                        "{e}"
                    );
                    None
                }
            })
            .collect()
        });
        let a = good(open_with(&archive, ""), "open");
        let there: Vec<_> = a.entries().iter().map(|e| e.path.clone()).collect();
        assert!(
            made.len() == 1 && there == [format!("{}.txt", made[0])],
            "{disk:?}, {round}: {made:?} say so, {there:?}"
        );
    }
    pretend(Disk::AsItIs);
}
/// Where no open file can be replaced, Furl lets go of the old archive for each attempt. While it waits for the next one nobody else may begin to change it.
#[cfg(windows)]
#[test]
fn who_waits_keeps_others_away() {
    use furl_engine::archive::io::{NewFile, Original, There};
    let _alone = alone();
    let s = Scratch::new("waits");
    let path = s.join("a.furl");
    // It gives up after two seconds, and as soon as these are over nothing of this says anything: then the PC was too slow.
    let in_two_seconds = |disk: Disk| {
        save(&path, "old");
        let reader = File::open(&path).unwrap();
        let original = Original::hold(&path).unwrap();
        let new = NewFile::new(&path).unwrap();
        new.file().write_at(0, b"new").unwrap();
        let begin = Instant::now();
        std::thread::scope(|scope| {
            let waits = scope.spawn(move || new.put_in_place(b"", There::IsStill(original)));
            let (mut refused, mut let_in) = (0, 0);
            while refused + let_in < 50 {
                // whoever asks all the time is in the way as well
                std::thread::sleep(Duration::from_millis(1));
                let is_over = waits.is_finished();
                if begin.elapsed() > Duration::from_millis(1500) {
                    return false;
                }
                assert!(!is_over, "{disk:?}: it did not wait for the one who reads the old one");
                match File::open_to_replace(&path) {
                    Ok(_) => let_in += 1,
                    Err(e) => refused += u32::from(e.os_code == IN_USE[0]),
                }
            }
            assert!(let_in < 25, "{disk:?}: {let_in} of 50 times somebody else could have begun to change it");
            drop(reader);
            let r = waits.join().unwrap();
            assert!(r.is_ok() || begin.elapsed() > Duration::from_secs(2), "{disk:?}: {r:?}");
            assert!(r.is_err() || load(&path) == b"new");
            r.is_ok()
        })
    };
    for disk in [Disk::Pool, Disk::Poor] {
        pretend(disk);
        assert!((0..3).any(|_| in_two_seconds(disk)), "{disk:?}: three times too slow");
        pretend(Disk::AsItIs);
    }
}

/// Another program changes or makes an archive while Furl is about to replace it, and Furl cannot keep it from that. What the other one has made stays, and nobody hears that all is well.
#[test]
fn an_archive_that_others_change_meanwhile() {
    let _alone = alone();
    let s = Scratch::new("others");
    save(s.join("in/a.txt"), "a");
    save(s.join("new.txt"), "new");
    save(s.join("other/b.txt"), "something that somebody else has added");
    let (inputs, o) = ([Input::from(s.join("new.txt"))], at_level(Level::Fast));
    // The job stands still where it has found the first file, and so has looked at the archive. Then another file takes its place, and it goes on.
    let at_once = |archive: &Path, run: &dyn Fn(ProgressFn, &StopToken) -> Result<Stats>| {
        let (done, stop) = (AtomicBool::new(false), StopToken::new());
        stop.pause();
        let progress = |p: &Progress| {
            if p.files_total != 0 && !done.swap(true, Relaxed) {
                fs::copy(s.join("theirs"), s.join("copy")).unwrap();
                fs::rename(s.join("copy"), archive).unwrap();
                stop.resume();
            }
        };
        (run(&progress, &stop), done.into_inner())
    };
    let is_told = |archive: &Path, (r, done): (Result<Stats>, bool), what: &str| {
        assert!(done, "{what}: it was too quick");
        let e = fails(r, Errc::InvalidArgument, what);
        assert!(e.to_string().contains("changed while Furl was working"), "{what}: {e}");
        assert!(load(archive) == load(s.join("theirs")), "{what}: what somebody else has made is gone");
        let left: Vec<_> = fs::read_dir(s.path()).unwrap().map(|x| x.unwrap().file_name()).collect();
        assert!(!left.iter().any(|x| x.to_string_lossy().ends_with(".tmp")), "{what}: {left:?}");
        fs::remove_file(archive).unwrap();
    };
    for name in names_of_kinds() {
        let archive = s.join(name);
        good(pack(&archive, &s.join("other"), &o), name);
        fs::copy(&archive, s.join("theirs")).unwrap();
        good(pack(&archive, &s.join("in"), &o), name);
        let add = UpdateRequest { add: inputs.to_vec(), ..Default::default() };
        let r = at_once(&archive, &|progress, stop| update(&archive, &add, &o, Some(progress), stop));
        is_told(&archive, r, &format!("{name}, added"));
        let new = CreateOptions { only_new: true, ..o.clone() };
        let r = at_once(&archive, &|progress, stop| create(&archive, &inputs, &new, Some(progress), stop));
        is_told(&archive, r, &format!("{name}, made"));
        // whoever has not looked, or has been asked, wants it replaced
        let (r, _) = at_once(&archive, &|progress, stop| create(&archive, &inputs, &o, Some(progress), stop));
        good(r, name);
        good(open_with(&archive, "").and_then(|a| a.check()), name);
    }
    let archive = s.join("v.furl");
    let r = at_once(&archive, &|progress, stop| snapshot(&archive, &inputs, &o, Some(progress), stop));
    is_told(&archive, r, "the first version");
}

/// An archive can have something in it that is called like itself, and somebody extracts it where it lies.
#[test]
fn an_archive_does_not_replace_itself() {
    let _alone = alone();
    for disk in [Disk::AsItIs, Disk::Poor] {
        pretend(disk);
        extracted_over_itself();
        pretend(Disk::AsItIs);
    }
}
fn extracted_over_itself() {
    let s = Scratch::new("itself");
    for name in names_of_kinds().into_iter().chain((with_7zip() && with_library()).then_some("a.7z.002")) {
        let (from, here) = (s.fresh(), s.fresh());
        save(from.join(name), "something else that is called like it");
        save(from.join("other.txt"), "other");
        // one that has been cut into parts is opened by the first of them
        let first = name.replace(".002", ".001");
        let whole = from.with_extension(name.trim_end_matches(".002"));
        good(pack(&whole, &from, &at_level(Level::Store)), name);
        let bytes = load(&whole);
        if first == name {
            save(here.join(name), &bytes);
        } else {
            save(here.join(&first), &bytes[..100]);
            save(here.join(name), &bytes[100..]);
        }
        let before = files_in(&here);
        for answer in [None, Some(Conflict::Replace), Some(Conflict::Rename)] {
            let what = format!("{name}, {answer:?}");
            let a = good(open_with(here.join(&first), ""), &what);
            let ask = |_: &ConflictInfo| answer.unwrap();
            let on_conflict = answer.map(|_| &ask as &(dyn Fn(&ConflictInfo) -> Conflict + Sync));
            let options = ExtractOptions { on_conflict, ..Default::default() };
            let r = good(a.extract(&[], &here, &options, NO_PROGRESS, &never()), &what);
            drop(a);
            let there = files_in(&here);
            assert!(before.iter().all(|(name, data)| there[name] == *data), "{what}: the archive is not what it was");
            assert!(there["other.txt"] == b"other", "{what}: the rest");
            if answer == Some(Conflict::Rename) {
                assert!(r.skipped.is_empty() && there.len() == before.len() + 2, "{what}: {:?}", there.keys());
            } else {
                assert!(r.skipped.len() == 1 && r.skipped[0].path.ends_with(name), "{what}: {:?}", r.skipped);
                assert!(r.skipped[0].reason.to_string().contains("the archive itself"), "{what}: {:?}", r.skipped);
            }
            fs::remove_file(here.join("other.txt")).unwrap();
        }
    }
}

/// What somebody chooses in an archive is the same for extracting as for deleting. Windows takes "Docs" and "docs" for one folder, but a ZIP file from
/// elsewhere can have both.
#[test]
fn folders_whose_names_differ_in_case() {
    let _alone = alone();
    let s = Scratch::new("case");
    let names = [
        "Docs/",
        "Docs/a.txt",
        "docs/b.txt",
        "docs/deep/c.txt",
        "Docs x/",
        "Docs x/d.txt",
        "docsx",
        "one.txt",
        "ONE.txt",
    ];
    let members: Vec<_> = names.iter().map(|name| handmade::member(name, name.trim_end_matches('/'))).collect();
    // Every file says what it is called. The list calls the second of two names that are the same for Windows "ONE (2).txt".
    let contents = |a: &dyn Archive| -> BTreeSet<Vec<u8>> {
        (0..a.entries().len()).filter(|&i| !a.entries()[i].is_folder()).map(|i| good(a.whole(i), "read")).collect()
    };
    for (chosen, many) in [("Docs", if CASE_MATTERS { 1 } else { 3 }), ("one.txt", 1), ("Docs x", 1)] {
        let archive = s.join("a.zip");
        save(&archive, handmade::zip(&members));
        let a = good(open_with(&archive, ""), chosen);
        let all = contents(&*a);
        let which = a.entries().iter().position(|e| e.path == chosen).unwrap() as u32;
        let to = s.fresh();
        good(a.extract(&[which], &to, &ExtractOptions::default(), NO_PROGRESS, &never()), chosen);
        let extracted: BTreeSet<Vec<u8>> = files_in(&to).into_values().collect();
        if chosen == "Docs" {
            // from within that folder: nothing in it is left out for the case of its letters
            let (to, options) = (s.fresh(), ExtractOptions { strip_prefix: chosen.into(), ..Default::default() });
            good(a.extract(&[which], &to, &options, NO_PROGRESS, &never()), chosen);
            let (inside, all) = (files_in(&to), ["a.txt", "b.txt", "deep/c.txt"]);
            assert_eq!(inside.keys().collect::<Vec<_>>(), all[..many].iter().collect::<Vec<_>>());
            assert!(inside.into_values().collect::<BTreeSet<_>>() == extracted);
        }
        drop(a);
        good(
            change(
                &archive,
                &UpdateRequest { remove: vec![chosen.into()], ..Default::default() },
                &at_level(Level::Balanced),
            ),
            chosen,
        );
        let left = contents(&*good(open_with(&archive, ""), chosen));
        let deleted: BTreeSet<Vec<u8>> = all.difference(&left).cloned().collect();
        assert_eq!(extracted.len(), many, "{chosen}: {extracted:?}");
        assert!(extracted == deleted, "{chosen}: extracted {extracted:?}, deleted {deleted:?}");
    }
}

/// An archive can have a file and a folder with the same name. Whoever chooses one of them does not mean the other one.
#[test]
fn a_file_and_a_folder_of_one_name() {
    let _alone = alone();
    let s = Scratch::new("one-name");
    save(s.join("A/notes"), "the file");
    save(s.join("B/notes/child"), "in the folder");
    let (file, folder): (Input, Input) = (s.join("A/notes").into(), s.join("B/notes").into());
    let options = at_level(Level::Fast);
    let mut same_path = 0;
    for name in ["a.furl", "versions.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz", "a.tar.zst"] {
        if !can_be_made(name) {
            continue;
        }
        let archive = s.join(name);
        if name == "versions.furl" {
            let both = [file.clone(), folder.clone()];
            good(snapshot(&archive, &both, &options, NO_PROGRESS, &never()), name);
        } else {
            good(make(&archive, std::slice::from_ref(&file), &options), name);
            let add = UpdateRequest { add: vec![folder.clone()], ..Default::default() };
            good(change(&archive, &add, &options), name);
        }
        let contents = |archive: &Path| -> Vec<String> {
            let a = good(open_with(archive, ""), name);
            let files = (0..a.entries().len()).filter(|&i| !a.entries()[i].is_folder());
            let mut all: Vec<_> = files.map(|i| String::from_utf8(good(a.whole(i), name)).unwrap()).collect();
            all.sort();
            all
        };
        assert_eq!(contents(&archive), ["in the folder", "the file"], "{name}");

        let a = good(open_with(&archive, ""), name);
        let place = |is_folder: bool| {
            let i = a.entries().iter().position(|e| e.is_folder() == is_folder && !e.path.contains('/'));
            i.unwrap_or_else(|| panic!("{name}: {:?}", a.entries()))
        };
        for (is_folder, own, other) in [(true, "in the folder", "the file"), (false, "the file", "in the folder")] {
            let (i, to) = (place(is_folder), s.fresh());
            let path = &a.entries()[i].path;
            same_path += usize::from(path == "notes");
            good(a.extract(&[i as u32], &to, &ExtractOptions::default(), NO_PROGRESS, &never()), name);
            let extracted: Vec<Vec<u8>> = files_in(&to).into_values().collect();
            assert!(extracted == [own.as_bytes()], "{name}: {} came out for {path:?}", extracted.len());

            let copy = s.join(format!("copy {name}"));
            fs::copy(&archive, &copy).unwrap();
            let remove = vec![format!("{path}{}", if is_folder { "/" } else { "" })];
            good(change(&copy, &UpdateRequest { remove, ..Default::default() }, &options), name);
            assert_eq!(contents(&copy), [other], "{name}: {path:?} is gone, a folder: {is_folder}");
        }
    }
    assert!(same_path >= 4, "some kinds have both under the very same name");
}

/// Up to Windows 10, "aux.c" is the same device as "aux". Since then it is a file like any other, the source code of Linux has several, and they keep their names.
#[test]
fn names_that_windows_does_not_reserve_any_more() {
    let _alone = alone();
    let s = Scratch::new("no-devices");
    let folder = s.join("in");
    if con_txt() != "con.txt" {
        return;
    }
    let names = ["aux.c", "aux.h", "con.txt", "nul.tar.gz", "Folder/com1.log", "Prn.d/plain"];
    names.iter().for_each(|name| save(folder.join(name), name));
    let want = files_in(&folder);
    assert_eq!(want.len(), names.len());
    for kind in names_of_kinds() {
        let archive = s.join(kind);
        good(pack(&archive, &folder, &Balanced.options()), kind);
        let (a, to) = (good(open_with(&archive, ""), kind), s.fresh());
        good(a.extract_all(&to), kind);
        same_files(&files_in(&to), &want, kind);
    }
}
/// Names that would leave the destination or mean something else to Windows.
#[test]
fn hostile_names() {
    let _alone = alone();
    let s = Scratch::new("names");
    save(s.join("f"), "some text");
    let names = [
        "../up.txt",
        "..\\..\\up2.txt",
        "C:/root.txt",
        "/root2.txt",
        "\\\\server\\share\\x",
        "a/../../up3.txt",
        "con",
        "aux.txt",
        "trailing.",
        "space ",
        "a:stream",
        "what?*.txt",
        "./dot",
        "NUL/x",
        "tab\tin name.x",
        "a//b",
        "...",
        "com1.log",
        "\u{202e}fdp.txt",
    ];
    for (i, name) in names.into_iter().enumerate() {
        let (archive, outer) = (s.join("n.furl"), s.join(format!("out{i}")));
        let to = outer.join("inner");
        fs::create_dir_all(&to).unwrap();
        // refusing is fine as well
        if make(&archive, &[input(s.join("f"), name)], &Balanced.options()).is_err() {
            continue;
        }
        let r = open_with(&archive, "").and_then(|a| a.extract_all(&to));
        let (inside, all) = (files_in(&to).len(), files_in(&outer).len());
        assert_eq!(inside, all, "{name:?} stays inside");
        assert!(r.is_err() || inside == 1, "{name:?} is extracted");
    }
    assert!(!Path::new("C:\\root.txt").exists() && !Path::new("C:\\root2.txt").exists());
}

/// What an archive says about its files, and what is said in the end about those that went into it, is what they were like when they were read, and not what their folder said before.
#[test]
fn what_was_read_is_counted() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("counted"), Content::new("counted"));
    let folder = s.join("in");
    let contents = [("small", "", c.make(Kind::Random, 26)), ("large", "old", c.make(Kind::Random, 5_000_000))];
    let year_2020 = SystemTime::UNIX_EPOCH + Duration::from_secs(1_577_836_800);
    const WITH_VERSIONS: &str = "versions.furl";
    let kinds = names_of_kinds().into_iter().map(|name| (name, false));
    // `again`: there is a version already with what was in the files before, and all of them are to be read once more
    for (name, again) in kinds.chain([(WITH_VERSIONS, false), (WITH_VERSIONS, true)]) {
        for password in ["", "secret"] {
            if name.contains(".tar") && !password.is_empty() {
                continue;
            }
            let (what, archive) = (format!("{name}, password {password:?}, again: {again}"), s.join(name));
            let _ = fs::remove_file(&archive);
            // Each time anew: as soon as anybody opens a file under this name, its folder knows better.
            remove_all(&folder).unwrap();
            save(folder.join("before"), "0123456789");
            for (file, old, _) in &contents {
                save(folder.join(file), old);
                fs::File::options().write(true).open(folder.join(file)).unwrap().set_modified(year_2020).unwrap();
            }
            let options = CreateOptions { password: password.into(), read_all: again, ..Fast.options() };
            let pack = if name == WITH_VERSIONS { snapshot } else { create };
            let pack = || good(pack(&archive, &[folder.clone().into()], &options, NO_PROGRESS, &never()), &what);
            if again {
                assert_eq!(pack().bytes_in, 13, "{what}");
            }
            for (file, _, now) in &contents {
                let _ = fs::remove_file(s.join(file));
                fs::hard_link(folder.join(file), s.join(file)).unwrap();
                save(s.join(file), now);
            }
            let r = pack();
            assert_eq!((r.files, r.bytes_in), (3, 5_000_036), "{what}");
            let to = s.fresh();
            good(open_with(&archive, password).and_then(|a| a.extract_all(&to)), &what);
            for (file, ..) in &contents {
                let [now, there] = [&folder, &to.join("in")].map(|x| modified(&fs::metadata(x.join(file)).unwrap()));
                assert!(now.abs_diff(there) < 20_000_000, "{what}: {file} is from {now}, and there from {there}");
            }
            remove_all(&to).unwrap();
            // and once more with what is in there already
            save(s.join("new"), "new");
            let add = UpdateRequest { add: vec![s.join("new").into()], ..Default::default() };
            let r = good(update(&archive, &add, &options, NO_PROGRESS, &never()), &what);
            assert_eq!((r.files, r.bytes_in), (4, 5_000_039), "{what}, and one more");
            let a = good(open_with(&archive, password), &what);
            assert_eq!(a.info().bytes_unpacked, 5_000_039, "{what}");
        }
    }
}
/// Folder listings lag behind for files written through another name, and files may grow while they are read.
#[test]
fn moving_targets() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("moving"), Content::new("moving"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("a.txt"), "");
    fs::create_dir_all(s.join("other")).unwrap();
    fs::hard_link(folder.join("a.txt"), s.join("other/a.txt")).unwrap();
    for n in [100, 70_000, 6_000_000] {
        let data = c.make(Kind::Text, n);
        save(s.join("other/a.txt"), &data);
        good(pack(&archive, &folder, &Balanced.options()), "create");
        let a = good(open_with(&archive, ""), "open");
        assert!(good(a.whole(0), "read") == data, "the true content is stored");
    }
    // something writes to the file all the time: the archive holds some state of it and is intact
    let (log, done) = (folder.join("log.txt"), AtomicBool::new(false));
    save(&log, c.make(Kind::Text, 500_000));
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let mut log = open_to_write(&log, true, false).unwrap();
            while !done.load(Relaxed) {
                log.write_all(b"another line in the log\r\n").unwrap();
            }
        });
        for _ in 0..10 {
            let made = pack(&archive, &folder, &Balanced.options());
            let sound = made.and_then(|_| open_with(&archive, "")?.check());
            if sound.is_err() {
                done.store(true, Relaxed);
            }
            good(sound, "create while somebody writes");
        }
        done.store(true, Relaxed);
    });
}

/// Somebody waits for a chance to write to a big file. It must not come before the last byte has been read and its checksum
/// made: then the archive would not be what it says.
#[test]
fn a_file_that_somebody_wants_to_change() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("waiting"), Content::new("waiting"));
    let (file, archive) = (s.join("big.txt"), s.join("a.furl"));
    let data = c.make(Kind::Text, 20_000_000);
    for way in [Fast, Balanced, Maximum, Ultra] {
        save(&file, &data);
        let (begun, done) = (AtomicBool::new(false), AtomicBool::new(false));
        let was_refused = std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                let mut refused = false;
                while !done.load(Relaxed) {
                    if !begun.load(Relaxed) {
                        std::thread::yield_now(); // a file that others have open is copied first, and nobody has to wait
                        continue;
                    }
                    match open_to_write(&file, false, true) {
                        Ok(f) => {
                            for at in (1_000_000..data.len() as u64).step_by(1_000_000) {
                                write_at(&f, at, b"SOMETHING ELSE");
                            }
                            break;
                        }
                        Err(_) => refused = true,
                    }
                    std::thread::yield_now();
                }
                refused
            });
            let options = CreateOptions { threads: 4, ..way.options() };
            let progress = |p: &Progress| begun.store(!p.current.is_empty(), Relaxed);
            let made = create(&archive, &[input(&file, "")], &options, Some(&progress), &StopToken::new());
            done.store(true, Relaxed);
            good(made, &format!("{way:?}: create"));
            waiting.join().unwrap()
        });
        assert!(was_refused || way != Ultra || !LOCKS_FILES, "{way:?}: nobody was refused, so this says nothing");
        good(good(open_with(&archive, ""), "open").check(), &format!("{way:?}: test"));
    }
}

/// On disks that are not run by one of Microsoft's file systems nothing is mapped into memory. Everything has to come out the
/// same.
#[test]
fn without_mappings() {
    struct Pretend;
    impl Pretend {
        fn new() -> Self {
            never_map(true);
            Self
        }
    }
    impl Drop for Pretend {
        fn drop(&mut self) {
            never_map(false);
        }
    }
    let _alone = alone();
    let (s, mut c) = (Scratch::new("unmapped"), Content::new("unmapped"));
    let folder = s.join("in");
    save(folder.join("big.dat"), c.make(Kind::Repeats, (or_long(40, 300) << 20) + 777));
    save(folder.join("middle.txt"), c.make(Kind::Text, (9 << 20) + 1));
    save(folder.join("small.bin"), c.make(Kind::Table, 256 << 10));
    some_files(&folder, &mut c, 60, 1_500_000);
    let all = look(&folder);
    // groups of 12 MB lie inside of the big file, and some copy from others
    let ways = [Store, Fast, Balanced, Little, Much].map(|way| (way, 0));
    for (way, megabytes) in ways.into_iter().chain([Fast, Balanced, Maximum, Ultra].map(|way| (way, 12))) {
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        let what = format!("{way:?}{}", if megabytes != 0 { ", small groups" } else { "" });
        let options = way.options();
        let (usual, plain) = (s.join(format!("usual-{what}.furl")), s.join(format!("plain-{what}.furl")));
        good(pack(&usual, &folder, &options), &what);
        let (to, back) = (s.fresh(), s.fresh());
        {
            let _pretend = Pretend::new();
            let file = File::open(&folder.join("big.dat")).unwrap();
            assert!(View::of(&file, 0, 1 << 20).is_none(), "no views while files are not to be mapped");
            good(pack(&plain, &folder, &options), &format!("{what} without mappings"));
            good(open_with(&usual, "").and_then(|a| a.extract_all(&to)), &format!("{what}: extract without mappings"));
        }
        same(&all, &look(&to), &format!("{what} extracted without mappings"));
        good(open_with(&plain, "").and_then(|a| a.extract_all(&back)), &format!("{what}: extract"));
        same(&all, &look(&back), &format!("{what} made without mappings"));
        assert!(contents_of(&usual) == contents_of(&plain), "{what}: the same archive with and without mappings");
        remove_all(&to).unwrap();
        remove_all(&back).unwrap();
    }
    let _pretend = Pretend::new();
    let options = CreateOptions { password: "secret".into(), ..Fast.options() };
    round_trip(&s, &folder, &options, "with a password and without mappings");
}

/// Letters of no alphabet that depend on the two before: nothing but the block sort makes much of them.
fn for_the_card(c: &mut Content, size: usize) -> Vec<u8> {
    let mut chain = vec![0x81u8, 0x92];
    while chain.len() < size {
        let (a, b, r) = (chain[chain.len() - 1], chain[chain.len() - 2], c.rng.number());
        let next = if r % 50 == 0 { r >> 8 } else { u64::from(a) * 5 + u64::from(b >> 4) * 3 + (r >> 8 & 1) };
        chain.push(0x81 + 0x11 * (next % 7) as u8);
    }
    chain
}
/// Whatever the graphics card does, the files are right.
#[test]
fn with_a_graphics_card() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("card"), Content::new("card"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("a book.txt"), c.make(Kind::Text, 20 << 20));
    save(folder.join("chain.abc"), for_the_card(&mut c, 24 << 20));
    some_files(&folder, &mut c, 25, 200_000);
    // the largest blocks, and many smaller ones: mistakes only happen after the card has done some
    let large = s.join("large.furl");
    good(pack(&large, &folder, &Maximum.options()), "create large blocks");
    good(pack(&archive, &folder, &Much.options()), "create");
    let (all, a, large) = (look(&folder), good(open_with(&archive, ""), "open"), good(open_with(&large, ""), "open"));
    use Mistake::*;
    let note = s.join("notes/card.txt");
    let goes_on = || Program::GoesOn { note: Some(note.clone()) };
    // the last one is what this PC has indeed
    for how in [None, NotThere, Late, Begin, Finish, End, Letter].map(Some).into_iter().chain([Option::None]) {
        let what = format!("{how:?}");
        let program = if c.rng.one_in(3) { Program::EndsSoon } else { goes_on() };
        let _card = Pretended::card(how, 1 << 18, program);
        for threads in [0, 2] {
            let to = s.fresh();
            let options = ExtractOptions { threads, ..Default::default() };
            good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            same(&all, &look(&to), &what);
            remove_all(&to).unwrap();
        }
        if matches!(how, Some(None) | Option::None) {
            good(large.check(), &format!("{what}, large blocks"));
        }
        // on a busy PC it can come too late now and then, as any card can
        for _ in 0..100 {
            if how != Some(None) || Pretended::blocks() > 5 {
                break;
            }
            good(a.check(), &what);
        }
        assert!(how != Some(None) || Pretended::blocks() > 5, "the card has not been asked");
        let fails = matches!(how, Some(NotThere | Begin | Finish | End | Letter | Hangs));
        assert!(how.is_none() || has_failed() == fails, "{what}: whether it has failed");
        for most in [1, 5000, 60_000] {
            let stop = stop_later(&mut c, most);
            let r = a.extract(&[], &s.fresh(), &ExtractOptions::default(), NO_PROGRESS, &stop);
            assert!(r.is_ok() || r.is_err_and(|e| e.code == Errc::Cancelled), "{what}: cancelled");
        }
        assert!(!note.exists(), "{what}: the note is still there");
    }
    // Somebody else has it, or it has brought down the program: then there is a note, for some time.
    let _card = Pretended::card(Some(None), 1 << 18, goes_on());
    let day = Duration::from_secs(24 * 3600);
    for (version, days, valid) in [(VERSION, 0, true), (VERSION, 29, true), (VERSION, 31, false), ("0.9", 0, false)] {
        save(&note, format!("Furl {version} was here"));
        let file = fs::File::options().write(true).open(&note).unwrap();
        file.set_modified(SystemTime::now() - day * days).unwrap();
        drop(file);
        let before = Pretended::blocks();
        good(a.check(), "with a note");
        assert_eq!(note.exists(), valid, "a note of {version} that is {days} days old");
        assert!(!valid || Pretended::blocks() == before, "it has been used all the same");
    }
    // what the archive itself has wrong stays wrong
    let mut bytes = load(&archive);
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    save(s.join("bad.furl"), bytes);
    fails(good(open_with(s.join("bad.furl"), ""), "open").check(), Errc::Corrupt, "a damaged one");
}

/// A card with room for one block is slow or hangs while the processor does all the others. Then the job ends well and without waiting for ever, or at once if somebody cancels it; the card is given back, and the next job works.
#[test]
fn a_card_with_work_left() {
    use Mistake::*;
    let _alone = alone();
    let (s, mut c) = (Scratch::new("card-work"), Content::new("card-work"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("chain.abc"), for_the_card(&mut c, 48 << 20));
    good(pack(&archive, &folder, &Maximum.options()), "create");
    let (all, a) = (files_in(&folder), good(open_with(&archive, ""), "open"));
    let extract = |stop: &StopToken| {
        let to = s.fresh();
        // with more of them nothing would be left for the card
        let two = ExtractOptions { threads: 2, ..Default::default() };
        let r = a.extract(&[], &to, &two, NO_PROGRESS, stop);
        let there = files_in(&to);
        remove_all(&to).unwrap();
        (r, there)
    };
    let closed = |what: &str| assert_eq!(Pretended::still_open(), 0, "{what}: the card is still open");
    // an emulated processor alone takes more than a minute
    let begin = Instant::now();
    good(extract(&never()).0, "without a card");
    let patience = Duration::from_secs(60) + 3 * begin.elapsed();
    for how in [Slow, Hangs] {
        // the card may come too late now and then, so until it has been seen at work
        let (mut worked, mut cancelled) = (0, 0);
        for round in 0..60 {
            if worked > 1 && cancelled > 1 {
                break;
            }
            let what = format!("{how:?}, round {round}");
            let _card = Pretended::card(Some(how), 1 << 20, Program::GoesOn { note: Option::None });
            let (stop, over, seen) = (StopToken::new(), AtomicBool::new(false), AtomicBool::new(false));
            let cancels = round % 2 != 0;
            let (r, there) = std::thread::scope(|scope| {
                scope.spawn(|| {
                    while !over.load(Relaxed) {
                        if Pretended::is_at_work() {
                            seen.store(true, Relaxed);
                            if cancels {
                                return stop.stop();
                            }
                        }
                        std::thread::yield_now();
                    }
                });
                let begin = Instant::now();
                let r = extract(&stop);
                over.store(true, Relaxed);
                assert!(begin.elapsed() < patience, "{what}: it took {:?}", begin.elapsed());
                r
            });
            closed(&what);
            let seen = seen.into_inner();
            match r {
                Ok(_) => {
                    same_files(&there, &all, &what);
                    worked += u32::from(seen);
                }
                Err(e) => {
                    assert!(e.code == Errc::Cancelled && seen && cancels, "{what}: {e}");
                    // nothing, or the whole of it
                    assert!(there.iter().all(|(name, data)| all[name] == *data), "{what}: half a file");
                    cancelled += 1;
                }
            }
            assert!(!seen || cancels || has_failed() == (how == Hangs), "{what}: whether it has failed");
            // and the next one, in the same program
            has_failed();
            let (r, there) = extract(&never());
            good(r, &what);
            same_files(&there, &all, &format!("{what}, the next job"));
            closed(&what);
        }
        assert!(worked > 1 && cancelled > 1, "{how:?}: {worked} and {cancelled} times the card had something to do");
    }
}

/// Archives behind a program that unpacks them. This one only looks like a program.
struct Programs {
    s: Scratch,
    folder: PathBuf,
    all: Tree,
    /// What `Furl.sfx` is taken for, which is not there yet.
    module: PathBuf,
    program: Vec<u8>,
    archive: PathBuf,
}
impl Programs {
    fn new(name: &str) -> Self {
        let (s, mut c) = (Scratch::new(name), Content::new("program"));
        let (folder, module) = (s.join("in"), s.join("Furl.sfx"));
        save(folder.join("big.dat"), c.make(Kind::Repeats, (2 << 20) + 777));
        save(folder.join("book.txt"), c.make(Kind::Text, 600_000));
        save(folder.join("again/big.dat"), &load(folder.join("big.dat"))[1_000_000..]);
        some_files(&folder, &mut c, 25, 100_000);
        *PLACE.lock().unwrap() = Some(module.clone());
        let (all, archive) = (look(&folder), s.join("a.furl.exe"));
        Self { s, folder, all, module, program: handmade::program(70_321, MARK), archive }
    }
}
one_for_each! { self_extracting_at:
    self_extracting_at_the_quick_levels &[(Store, 0), (Fast, 0), (Balanced, 0), (Fast, 1)];
    self_extracting_for_large_folders &[(Little, 0), (Much, 0), (Folder, 0), (Balanced, 1)];
    self_extracting_at_the_highest_levels &[(Maximum, 0), (Ultra, 0), (Maximum, 1), (Ultra, 1)];
}
fn self_extracting_at(ways: &[(Way, u64)]) {
    let _alone = alone();
    let Programs { s, folder, all, module, program, archive } = Programs::new("programs");
    save(&module, &program);
    for &(way, megabytes) in ways {
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        let locked = matches!(way, Balanced | Ultra).then_some((true, "secret"));
        for (mapped, password) in [(true, ""), (false, "")].into_iter().chain(locked) {
            let what = format!("{way:?}, {megabytes} MB, mapped {mapped}, password {password:?}");
            let options = CreateOptions { password: password.into(), ..way.options() };
            never_map(!mapped);
            let packed = pack(&archive, &folder, &options);
            never_map(false);
            good(packed, &what);
            let bytes = load(&archive);
            assert!(bytes.starts_with(&program), "{what}: the program is as it was");
            assert!(is_archive(&archive) && settings_of(&archive) == Settings::default(), "{what}");
            // behind it lies an archive like any other
            let cut = s.join("cut.furl");
            save(&cut, &bytes[program.len()..]);
            for (file, format) in [(&archive, Format::SelfExtracting), (&cut, Format::Furl)] {
                let a = good(open_with(file, password), &what);
                assert_eq!((a.info().format, a.info().can_change), (format, true), "{what}");
                good(a.check(), &what);
                let to = s.fresh();
                good(a.extract_all(&to), &what);
                same(&all, &look(&to), &what);
                remove_all(&to).unwrap();
            }
            if password.is_empty() {
                let usual = s.join("usual.furl");
                good(pack(&usual, &folder, &options), &what);
                assert!(contents_of(&usual) == contents_of(&cut), "{what}: the same archive");
            }
            // it stays a program when something is added
            let new = [input(folder.join("book.txt"), "new.txt")].to_vec();
            let request = UpdateRequest { add: new, remove: vec!["docs".into()], ..Default::default() };
            good(change(&archive, &request, &options), &what);
            assert!(load(&archive).starts_with(&program), "{what}: still a program");
            let a = good(open_with(&archive, password), &what);
            good(a.check(), &what);
            let names: Vec<&str> = a.entries().iter().map(|e| &e.path[..]).collect();
            assert!(names.contains(&"new.txt") && !names.iter().any(|n| n.starts_with("docs")), "{what}: {names:?}");
        }
    }
}
#[test]
fn self_extracting() {
    let _alone = alone();
    let Programs { s, folder, module, program, archive, .. } = Programs::new("program");
    let mut c = Content::new("damage to programs");

    // what Furl.sfx can have
    fails(pack(&archive, &folder, &Fast.options()), Errc::Unsupported, "no Furl.sfx");
    for (bytes, what) in [
        (program[..70_000].to_vec(), "a part of it"),
        ([&program[..], b"x"].concat(), "with something behind it"),
        (b"MZ".to_vec(), "hardly anything"),
        (handmade::program(70_321, "Furl unpacks itself, 0.9."), "another version"),
        (handmade::program(70_321, &MARK.replace(", format 5", "")), "this version, before the format was a new one"),
    ] {
        save(&module, bytes);
        fails(pack(&archive, &folder, &Fast.options()), Errc::Unsupported, what);
        assert!(!archive.exists(), "{what}");
    }
    save(&module, &program);

    // what is opened afterwards has to be there; the settings stay when something is added
    let opens = |open: &str| CreateOptions { open_after: open.into(), ..Fast.options() };
    fails(pack(&archive, &folder, &opens("nothing.txt")), Errc::InvalidArgument, "not there");
    fails(pack(&archive, &folder, &opens("again")), Errc::InvalidArgument, "a folder");
    good(pack(&archive, &folder, &opens("BOOK.TXT")), "opens a book");
    let request = UpdateRequest { remove: vec!["again".into()], ..Default::default() };
    good(change(&archive, &request, &Fast.options()), "without some");
    assert_eq!(settings_of(&archive).open, "book.txt");
    // What another version of Furl has put in front could not read what the archive becomes, so it gets the program of this one.
    let bytes = load(&archive);
    let old = handmade::program(70_321, "Furl unpacks itself, 0.9.");
    let made_before = s.join("old.furl.exe");
    save(&made_before, [&old[..], &bytes[program.len()..]].concat());
    good(open_with(&made_before, "").and_then(|a| a.check()), "of another version");
    good(change(&made_before, &request, &Fast.options()), "of another version, without some");
    assert!(load(&made_before).starts_with(&program), "a new program");
    assert_eq!(settings_of(&made_before).open, "book.txt");
    good(open_with(&made_before, "").and_then(|a| a.check()), "of another version, after that");
    // the end of its name decides, unless somebody has chosen a kind
    good(pack(s.join("b.furl"), &folder, &Fast.options()), "a plain one");
    assert!(load(s.join("b.furl")).starts_with(b"FURL"));
    good(pack(s.join("Typed.Exe"), &folder, &Fast.options()), "a whole name that somebody has typed");
    assert!(load(s.join("Typed.Exe")).starts_with(&program) && is_archive(&s.join("Typed.Exe")));
    let options = CreateOptions { keep_existing: true, ..Fast.options() };
    assert_eq!(good(pack(&archive, &folder, &options), "another").archive, s.join("a (2).furl.exe"));

    // what lies behind it does not matter: whoever signs the whole file puts something there
    good(pack(&archive, &folder, &Balanced.options()), "a new one");
    let bytes = load(&archive);
    let signed = s.join("signed.furl.exe");
    save(&signed, [&bytes[..], &[0x30; 5000]].concat());
    good(open_with(&signed, "").and_then(|a| a.check()), "with something behind it");
    good(change(&signed, &request, &Fast.options()), "changed");
    good(open_with(&signed, "").and_then(|a| a.check()), "after that");
    // damage anywhere in the archive is found, and a file that is cut off as well
    for i in 0..or_long(30, 300) {
        let mut bad = bytes.clone();
        let at = program.len() + c.rng.below(bad.len() - program.len());
        if i % 3 == 0 {
            bad.truncate(at)
        } else {
            bad[at] ^= 1 + c.rng.below(255) as u8
        }
        save(s.join("bad.furl.exe"), bad);
        let sound = open_with(s.join("bad.furl.exe"), "").and_then(|a| a.check());
        assert!(sound.is_err() || (program.len()..program.len() + 30).contains(&at), "damage at {at} is not found");
    }
    *PLACE.lock().unwrap() = None;
}

/// More than one group, and files that continue in the next one.
#[test]
fn big_files() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("big"), Content::new("big"));
    let folder = s.join("in");
    save(folder.join("a.dat"), c.make(Kind::Table, 150 << 20));
    save(folder.join("b.dat"), c.make(Kind::Repeats, (170 << 20) + 12345));
    save(folder.join("c.txt"), c.make(Kind::Text, 20 << 20));
    save(folder.join("d.txt"), c.make(Kind::Code, 3 << 20));
    round_trip(&s, &folder, &Fast.options(), "three hundred megabytes");
    remove_all(&folder).unwrap();

    // one file of all kinds, with repeats near and far, that goes to the disk part by part
    let size = (or_long(70, 290) << 20) + 4321;
    let mut all: Vec<u8> = Vec::with_capacity(size + (8 << 20));
    while all.len() < size {
        let n = 1 + c.rng.below(5 << 20);
        all.extend(c.any(n));
        if all.len() >= 4 << 20 && c.rng.one_in(3) {
            let n = 1 + c.rng.below(3 << 20);
            let from = c.rng.below(all.len() - n);
            all.extend_from_within(from..from + n);
        }
    }
    all.truncate(size);
    save(folder.join("one.bin"), &all);
    let before = part_size();
    for way in WAYS {
        let options = way.options();
        set_part_size(if way.level() == Level::Balanced { 16 << 20 } else { 1 << 20 });
        round_trip(&s, &folder, &options, &format!("a big file of all kinds, {way:?}"));
    }
    set_part_size(before);
    remove_all(&folder).unwrap();

    // Data that hardly shrink, with repeats in between. What is left of a piece without its repeats has memory of its own;
    // still, such pieces are read once more from the group's, when everybody else may have let go of that.
    let mut some = c.make(Kind::Table, 500_000);
    for _ in 0..6 {
        let part = c.make(Kind::Dense, 400_000);
        some.extend_from_slice(&part);
        some.extend_from_slice(&part[1000..30_000]);
    }
    let all: Vec<u8> = some.iter().copied().cycle().take(20_000_000).collect();
    save(folder.join("again.bin"), all);
    for i in 0..or_long(12, 60) {
        let way = if i % 4 != 0 { Maximum } else { Balanced };
        let options = CreateOptions { threads: 4 + c.rng.below(4) as u32, ..way.options() };
        round_trip(&s, &folder, &options, &format!("data that hardly shrink, {way:?}"));
    }
}

/// Large texts that people wrote are sorted four times as much at a time as others. Threads share the steps of such a block, which must not show in the archive: `any_number_of_threads_much` has some of them.
#[test]
fn large_blocks_of_prose() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("prose"), Content::new("prose"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("book.txt"), c.make(Kind::Text, 11_000_000));
    save(folder.join("program.rs"), c.make(Kind::Code, 9_000_000)); // comes first, and up to half of a block at the border
    round_trip_in(&archive, &s, &folder, &Much.options(), "prose");
    let index = Container::open(&archive, "", &StopToken::default()).ok().unwrap().index;
    let blocks = index.groups.iter().flat_map(|g| &g.blocks).filter(|b| b.codec == Codec::Sorted);
    let sizes: Vec<u64> = blocks.map(|b| b.pieces.iter().map(|p| u64::from(p.size)).sum()).collect();
    let (large, small): (Vec<u64>, Vec<u64>) = sizes.iter().partition(|x| **x > 4 << 20);
    assert!(large.iter().sum::<u64>() >= 7 << 20 && large.iter().all(|x| *x <= 8 << 20), "prose: {sizes:?}");
    assert!(small.iter().sum::<u64>() >= 4 << 20 && small.iter().all(|x| *x <= 2 << 20), "source code: {sizes:?}");
}

// The archive is the same whatever the number of threads.
one_for_each! { with_any_number_of_threads:
    any_number_of_threads_fast (Fast, false);
    any_number_of_threads_balanced (Balanced, false);
    any_number_of_threads_little (Little, false);
    any_number_of_threads_much (Much, false);
    any_number_of_threads_maximum (Maximum, false);
    any_number_of_threads_ultra (Ultra, false);
    any_number_of_threads_fast_in_small_groups (Fast, true);
    any_number_of_threads_little_in_small_groups (Little, true);
    any_number_of_threads_folder_in_small_groups (Folder, true);
    any_number_of_threads_maximum_in_small_groups (Maximum, true);
    any_number_of_threads_ultra_in_small_groups (Ultra, true);
}
fn with_any_number_of_threads((way, small): (Way, bool)) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("threads"), Content::new("threads"));
    let folder = s.join("in");
    save(folder.join("c.txt"), c.make(Kind::Text, 20 << 20));
    save(folder.join("d.txt"), c.make(Kind::Code, 3 << 20));
    some_files(&folder, &mut c, 40, 3_000_000);
    save_versions(&folder.join("again"), &mut c);
    let all = look(&folder);
    let _small = small.then(|| SmallGroups::of(4));
    let made = |threads: u32| {
        let what = format!("{way:?}{}, {threads} threads", if small { ", small groups" } else { "" });
        let archive = s.join(format!("{threads}.furl"));
        good(pack(&archive, &folder, &CreateOptions { threads, ..way.options() }), &what);
        let (a, to) = (good(open_with(&archive, ""), &what), s.join(format!("out {threads}")));
        let options = ExtractOptions { threads, ..Default::default() };
        good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
        same(&all, &look(&to), &what);
        remove_all(&to).unwrap();
        (what, contents_of(&archive))
    };
    // Nobody gets more than four for each processor, so with few of these the last ones are the same.
    let counts: BTreeSet<u32> = [1, 2, 5, 32, 100].map(thread_count).into();
    // side by side, as those with few threads leave most processors with nothing to do
    let archives: Vec<_> = thread::scope(|scope| {
        let tasks: Vec<_> = counts.iter().map(|&threads| scope.spawn(move || made(threads))).collect();
        tasks.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert!(archives.len() > 3);
    for (what, content) in &archives[1..] {
        assert!(*content == archives[0].1, "{what}: another archive than with one");
    }
}

/// The search for repeats that are far apart goes through all of the data several times if there is little memory for it. The archive is the same.
#[test]
fn the_same_archive_with_little_memory() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("little-memory"), Content::new("little-memory"));
    let folder = s.join("in");
    for (name, kind) in [("a.dll", Kind::Program), ("b.so", Kind::Arm), ("c.bin", Kind::Repeats), ("d.txt", Kind::Text)]
    {
        let data = c.make(kind, 2 << 20);
        save(folder.join(name), &data);
        // the same once more, but for a byte now and then
        let changed = data.iter().enumerate().map(|(i, b)| if i % 9973 == 0 { !b } else { *b });
        save(folder.join(format!("again {name}")), changed.collect::<Vec<u8>>());
    }
    let usual = MOST_SAMPLES.load(Relaxed);
    for way in [Little, Folder, Maximum, Ultra] {
        let made = |name: &str, most: usize| {
            MOST_SAMPLES.store(most, Relaxed);
            let done = pack(s.join(name), &folder, &way.options());
            MOST_SAMPLES.store(usual, Relaxed);
            contents_of(&good(done, &format!("{way:?}, {most} bytes at a time")).archive)
        };
        assert!(
            made("much.furl", usual) == made("little.furl", 1 << 20),
            "{way:?}: another archive with little memory"
        );
    }
}

/// Files and folders of your own: FURL_REAL=C:\some\folder;D:\and\another
#[test]
fn real_files() {
    let _alone = alone();
    let s = Scratch::new("real");
    for path in std::env::var("FURL_REAL").unwrap_or_default().split(';').filter(|p| !p.is_empty()) {
        let path = Path::new(path);
        for way in WAYS {
            let what = format!("{}, {way:?}", path.display());
            let stats = good(make(s.join("real.furl"), &[input(path, "it")], &way.options()), &what);
            let to = s.fresh();
            good(open_with(s.join("real.furl"), "").and_then(|a| a.extract_all(&to)), &what);
            if path.is_dir() {
                same(&look(path), &look(&to.join("it")), &what);
            } else {
                assert!(load(path) == load(to.join("it")), "{what}");
            }
            println!("  {what:<40} {:12} -> {:11}", stats.bytes_in, stats.bytes_packed);
            remove_all(&to).unwrap();
        }
    }
}
