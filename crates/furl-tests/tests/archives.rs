//! Furl's own archives through the public interface: packed in every way there is, changed, damaged, interrupted.
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

use furl_engine::archive::group::PATIENCE;
use furl_engine::archive::io::{File, View, never_map, part_size, set_part_size};
use furl_engine::archive::program::{MARK, PLACE, Settings, settings_of};
use furl_engine::archive::read::KEEP_AT_MOST;
use furl_engine::card::{Program, has_failed};
use furl_engine::*;
use furl_tests::system::{LOCKS_FILES, open_to_write, set_attributes, write_at};
use furl_tests::*;

/// One test at a time: they use all processors as it is, and some change how the engine goes about its work.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let guard = ONE.lock().unwrap_or_else(|e| e.into_inner());
    set_part_size(1 << 20); // so that many files have several
    guard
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
}
use Way::*;
const WAYS: [Way; 7] = [Store, Fast, Balanced, Little, Much, Folder, Maximum];
impl Way {
    fn level(self) -> Level {
        match self {
            Store => Level::Store,
            Fast => Level::Fast,
            Maximum => Level::Maximum,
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
    every_size_with("more sizes", &[Much, Folder, Maximum]);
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

#[test]
fn changes() {
    let _alone = alone();
    change_at_random("update", Balanced);
}
/// Groups stay for as long as somebody needs something of them, if only another group.
#[test]
fn changes_when_groups_copy_from_others() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    for way in [Fast, Maximum] {
        change_at_random("update groups", way);
    }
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
        let files = a.entries().iter().enumerate().filter(|(_, e)| !e.is_folder());
        let have: Files = files.map(|(i, e)| (e.path.clone(), good(a.whole(i), what))).collect();
        same_files(&have, want, what);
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

/// What groups have in common is only there once, and every file comes back, whether together with the others or not.
#[test]
fn groups_that_copy_from_others() {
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
    for (round, way) in [Fast, Balanced, Little, Much, Folder, Maximum].into_iter().enumerate() {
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
        };
        let (preview, large) = (camera.shoot(&mut c.rng), Camera::any(&mut c.rng).shoot(&mut c.rng));
        save(folder.join(format!("{i}.jpg")), with_previews(&large, &words, &preview));
    }
    for way in WAYS {
        round_trip(&s, &folder, &way.options(), &format!("{way:?}"));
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
/// Whatever a released version of Furl has made can be opened for ever, changed and unpacked. Checksums tell whether it is all right. See
/// `released/make.py` for what is in there.
#[test]
fn released_archives() {
    let _alone = alone();
    let s = Scratch::new("released");
    let mut count = 0;
    for e in fs::read_dir("tests/released").unwrap() {
        let path = e.unwrap().path();
        let what = path.file_name().unwrap().to_string_lossy().into_owned();
        if !what.ends_with(".furl") {
            continue;
        }
        count += 1;
        let password = if what.contains("secret") { "secret" } else { "" };
        let a = good(open_with(&path, password), &what);
        assert!((1..=4).contains(&a.info().format_version), "{what}: version {}", a.info().format_version);
        good(a.check(), &what);
        assert_eq!(
            a.info().versions.len(),
            if what.contains("versions") { 4 } else { usize::from(what.contains("image")) },
            "{what}"
        );
        for v in &a.info().versions {
            good(good(open_version(&path, password, v.number, &never()), &what).check(), &what);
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
        assert!(a.info().format_version > 3, "{what}");
        good(a.check(), &what);
    }
    assert_eq!(count, 22);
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
    let contents: Vec<Vec<u8>> = kinds.iter().map(|k| c.make(*k, 300_000)).collect();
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
            let least = good(pack(&archive, &plain, &options), &what).bytes_packed;
            let packed = good(pack(&archive, &folder, &options), &what).bytes_packed;
            let most = least / 100 * if megabytes == 0 { 103 } else { 110 } + 9000;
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
    let options = Much.options();
    let mut before = 0;
    for part in [0, content / 5, content / 2, content] {
        PATIENCE.content.store(part as u64, Relaxed);
        PATIENCE.share.store(u64::MAX, Relaxed);
        round_trip(&s, &folder, &options, &format!("content of {part} bytes"));
        good(pack(&archive, &folder, &options), "some");
        let opened = good(open_with(&archive, ""), "some").info().bytes_opened;
        assert!(
            if part == 0 { opened == 0 } else { opened > before },
            "{opened} bytes opened, {before} with less content"
        );
        before = opened;
    }
    for (ratio, opens) in [(1, false), (100, true)] {
        PATIENCE.ratio.store(ratio, Relaxed);
        good(pack(&archive, &folder, &options), "ratio");
        assert_eq!(good(open_with(&archive, ""), "ratio").info().bytes_opened != 0, opens);
    }
}
/// Streams that are longer than a group, some with a thousand times as much content.
#[test]
fn long_streams() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("streams"), Content::new("streams"));
    let archive = s.join("a.furl");
    let zeros = vec![0; 30 << 20];
    let mut some = Vec::new();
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
        for (way, megabytes) in [(Balanced, 0), (Balanced, 4), (Much, 5), (Maximum, 1), (Maximum, 4), (Maximum, 0)] {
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
                4 if name != "zeros.gz" => 60,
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
    let _alone = alone();
    let (s, mut c) = (Scratch::new("partial"), Content::new("partial"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    some_files(&folder, &mut c, 80, 700_000);
    let twin = c.make(Kind::Mixed, 400_000);
    save(folder.join("docs/twin a"), &twin);
    save(folder.join("src/twin b"), &twin);
    let all = files_in(&folder);
    for way in [Fast, Balanced, Little, Much] {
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
    for way in [Fast, Balanced, Maximum] {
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
        assert!(was_refused || way != Maximum || !LOCKS_FILES, "{way:?}: nobody was refused, so this says nothing");
        good(good(open_with(&archive, ""), "open").check(), &format!("{way:?}: test"));
    }
}

/// Without its header and index, which hold random numbers and the time of creation.
fn contents_of(archive: &Path) -> Vec<u8> {
    let all = load(archive);
    let index_at = u64::from_le_bytes(all[16..24].try_into().unwrap()) as usize;
    all[64..index_at].to_vec()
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
    for (way, megabytes) in ways.into_iter().chain([Fast, Balanced, Maximum].map(|way| (way, 12))) {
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

/// Whatever the graphics card does, the files are right.
#[test]
fn with_a_graphics_card() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("card"), Content::new("card"));
    let (folder, archive) = (s.join("in"), s.join("a.furl"));
    save(folder.join("a book.txt"), c.make(Kind::Text, 20 << 20));
    // Letters of no alphabet that depend on the two before: nothing but the block sort makes much of them.
    let mut chain = vec![0x81u8, 0x92];
    while chain.len() < 24 << 20 {
        let (a, b, r) = (chain[chain.len() - 1], chain[chain.len() - 2], c.rng.number());
        let next = if r % 50 == 0 { r >> 8 } else { u64::from(a) * 5 + u64::from(b >> 4) * 3 + (r >> 8 & 1) };
        chain.push(0x81 + 0x11 * (next % 7) as u8);
    }
    save(folder.join("chain.abc"), chain);
    some_files(&folder, &mut c, 25, 200_000);
    good(pack(&archive, &folder, &Maximum.options()), "create");
    let (all, a) = (look(&folder), good(open_with(&archive, ""), "open"));
    use Mistake::*;
    let note = s.join("notes/card.txt");
    let goes_on = || Program::GoesOn { note: Some(note.clone()) };
    // the last one is what this PC has indeed
    for how in [None, NotThere, Late, Begin, Finish, End, Letter].map(Some).into_iter().chain([Option::None]) {
        let what = format!("{how:?}");
        let program = if c.rng.one_in(3) { Program::EndsSoon } else { goes_on() };
        let _card = Pretended::card(how, 1 << 20, program);
        for threads in [0, 2] {
            let to = s.fresh();
            let options = ExtractOptions { threads, ..Default::default() };
            good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            same(&all, &look(&to), &what);
            remove_all(&to).unwrap();
        }
        // on a busy PC it can come too late now and then, as any card can
        for _ in 0..100 {
            if how != Some(None) || Pretended::blocks() > 5 {
                break;
            }
            good(a.check(), &what);
        }
        assert!(how != Some(None) || Pretended::blocks() > 5, "the card has not been asked");
        let fails = matches!(how, Some(NotThere | Begin | Finish | End | Letter));
        assert!(how.is_none() || has_failed() == fails, "{what}: whether it has failed");
        for most in [1, 5000, 60_000] {
            let stop = stop_later(&mut c, most);
            let r = a.extract(&[], &s.fresh(), &ExtractOptions::default(), NO_PROGRESS, &stop);
            assert!(r.is_ok() || r.is_err_and(|e| e.code == Errc::Cancelled), "{what}: cancelled");
        }
        assert!(!note.exists(), "{what}: the note is still there");
    }
    // Somebody else has it, or it has brought down the program: then there is a note, for some time.
    let _card = Pretended::card(Some(None), 1 << 20, goes_on());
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

/// Archives behind a program that unpacks them. This one only looks like a program.
#[test]
fn self_extracting() {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("program"), Content::new("program"));
    let (folder, module) = (s.join("in"), s.join("Furl.sfx"));
    save(folder.join("big.dat"), c.make(Kind::Repeats, (2 << 20) + 777));
    save(folder.join("book.txt"), c.make(Kind::Text, 600_000));
    save(folder.join("again/big.dat"), &load(folder.join("big.dat"))[1_000_000..]);
    some_files(&folder, &mut c, 25, 100_000);
    let all = look(&folder);
    let program = handmade::program(70_321, MARK);
    let archive = s.join("a.furl.exe");

    // what Furl.sfx can have
    *PLACE.lock().unwrap() = Some(module.clone());
    fails(pack(&archive, &folder, &Fast.options()), Errc::Unsupported, "no Furl.sfx");
    for (bytes, what) in [
        (program[..70_000].to_vec(), "a part of it"),
        ([&program[..], b"x"].concat(), "with something behind it"),
        (b"MZ".to_vec(), "hardly anything"),
        (handmade::program(70_321, "Furl unpacks itself, 0.9."), "another version"),
    ] {
        save(&module, bytes);
        fails(pack(&archive, &folder, &Fast.options()), Errc::Unsupported, what);
        assert!(!archive.exists(), "{what}");
    }
    save(&module, &program);

    let ways = WAYS.map(|way| (way, 0)).into_iter().chain([Fast, Balanced, Maximum].map(|way| (way, 1)));
    for (way, megabytes) in ways {
        let _small = (megabytes != 0).then(|| SmallGroups::of(megabytes));
        let locked = matches!(way, Balanced | Maximum).then_some((true, "secret"));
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

/// The archive is the same whatever the number of threads. In three parts, because they take long and need nothing of each other.
#[test]
fn any_number_of_threads() {
    with_any_number_of_threads(&[(Fast, false), (Balanced, false), (Little, false)]);
}
#[test]
fn any_number_of_threads_for_much_text() {
    with_any_number_of_threads(&[(Much, false), (Maximum, false)]);
}
#[test]
fn any_number_of_threads_in_small_groups() {
    with_any_number_of_threads(&[Fast, Little, Folder, Maximum].map(|way| (way, true)));
}
fn with_any_number_of_threads(ways: &[(Way, bool)]) {
    let _alone = alone();
    let (s, mut c) = (Scratch::new("threads"), Content::new("threads"));
    let (folder, archive) = (s.join("in"), s.join("t.furl"));
    save(folder.join("c.txt"), c.make(Kind::Text, 20 << 20));
    save(folder.join("d.txt"), c.make(Kind::Code, 3 << 20));
    some_files(&folder, &mut c, 40, 3_000_000);
    save_versions(&folder.join("again"), &mut c);
    let (all, mut first) = (look(&folder), BTreeMap::new());
    for threads in [1, 2, 5, 32, 100] {
        for &(way, small) in ways {
            let _small = small.then(|| SmallGroups::of(4));
            let what = format!("{way:?}{}, {threads} threads", if small { ", small groups" } else { "" });
            good(pack(&archive, &folder, &CreateOptions { threads, ..way.options() }), &what);
            let (a, to) = (good(open_with(&archive, ""), &what), s.fresh());
            let options = ExtractOptions { threads, ..Default::default() };
            good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), &what);
            same(&all, &look(&to), &what);
            remove_all(&to).unwrap();
            let now = contents_of(&archive);
            let same = first.entry(format!("{way:?} {small}")).or_insert_with(|| now.clone()) == &now;
            assert!(same, "{what}: another archive than with one");
        }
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
