//! Archives of other kinds once more, with a library of the system that can do no more than the one of Windows 10: no XZ, no BZIP2 and no ZSTD.
//! `old_library()` sees to that.
#[path = "formats.rs"]
mod formats;

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use furl_engine::archive::other::pack::{Method, pack_part};
use furl_engine::*;
use furl_tests::*;

/// A .zst file that nobody had to pack.
fn stored_as_zstd(data: &[u8]) -> Vec<u8> {
    let mut b = b"\x28\xb5\x2f\xfd".to_vec();
    b.extend_from_slice(&[0xa0]); // one segment, a size of four bytes
    b.extend_from_slice(&(data.len() as u32).to_le_bytes());
    let parts = data.chunks(100_000);
    let last = parts.len() - 1;
    for (i, part) in parts.enumerate() {
        b.extend_from_slice(&((part.len() << 3 | usize::from(i == last)) as u32).to_le_bytes()[..3]);
        b.extend_from_slice(part);
    }
    b
}

/// Here only the library of 7-Zip can read these, and it does since 24.01. The one that comes with Furl is newer, that of Ubuntu 24.04 is not.
fn knows_zstandard(s: &Scratch) -> bool {
    save(s.join("known.zst"), stored_as_zstd(b"content"));
    let is_known = open_with(s.join("known.zst"), "").and_then(|a| a.check()).is_ok();
    assert!(is_known || !cfg!(windows), "the library that comes with Furl does not know Zstandard");
    is_known
}

#[test]
fn what_cannot_be_made() {
    let s = Scratch::new("cannot");
    save(s.join("in/a.txt"), "content");
    let refused = |r: Result<Stats>, why: &str, what: &str| {
        let e = r.expect_err(what);
        assert!(e.code == Errc::Unsupported && e.detail.contains(why), "{what}: {e:?}");
    };
    let folder = s.join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let archive = folder.join("a.tar.zst");
    refused(pack(&archive, &s.join("in"), &CreateOptions::default()), "TAR.ZST", "a new one");
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0, "something was left behind");
    if !with_7zip() || !knows_zstandard(&s) {
        return println!("there is no 7-Zip here that is new enough, so nobody can read them either");
    }
    // but it can be read, like all the others
    good(pack(s.join("a.tar"), &s.join("in"), &CreateOptions::default()), "a TAR archive");
    let bytes = stored_as_zstd(&load(s.join("a.tar")));
    save(&archive, &bytes);
    let a = good(open_with(&archive, ""), "open");
    assert_eq!((a.info().format, a.info().can_change), (Format::TarZst, false));
    let to = s.fresh();
    good(a.extract_all(&to), "extract");
    same_files(&files_in(&to), &files_in(&s.join("in")), "extract");
    drop(a);
    let u = UpdateRequest { add: vec![s.join("in/a.txt").into()], ..Default::default() };
    refused(change(&archive, &u, &CreateOptions::default()), "is read-only", "an old one");
    assert!(load(&archive) == bytes, "it is not the same any more");
    // one of which nothing can be made
    save(s.join("bad.tar.zst"), &bytes[..7]);
    fails(open_with(s.join("bad.tar.zst"), ""), Errc::Corrupt, "cut");
}

/// The library that has no BZIP2, XZ or ZSTD does not have them for ZIP files either.
#[test]
fn zip_files_with_other_methods() {
    let s = Scratch::new("methods");
    if !with_7zip() {
        return println!("there is no 7-Zip here");
    }
    let text = "some words, some more words".repeat(100);
    let bzip2 = pack_part(Method::Bzip2, Level::Fast, text.as_bytes(), &StopToken::new()).unwrap();
    let mut all = vec![(12, bzip2)];
    if knows_zstandard(&s) {
        all.push((93, stored_as_zstd(text.as_bytes())));
    }
    for (method, packed) in all {
        let mut b = handmade::zip(&[handmade::Member { method, ..handmade::member("a.txt", packed) }]);
        // the size and the checksum are those of the text
        for (record, at) in [(b"PK\x01\x02", 16), (b"PK\x03\x04", 14)] {
            let at = at + b.windows(4).position(|w| w == record).unwrap();
            b[at..at + 4].copy_from_slice(&archive::other::crc32(0, text.as_bytes()).to_le_bytes());
            b[at + 8..at + 12].copy_from_slice(&(text.len() as u32).to_le_bytes());
        }
        let archive = s.join("a.zip");
        save(&archive, b);
        let a = good(open_with(&archive, ""), &format!("method {method}"));
        // that is how those look that 7z.dll reads
        assert_eq!((a.info().format, &a.info().format_name[..]), (Format::Other, "ZIP"), "method {method}");
        good(a.check(), &format!("method {method}"));
        assert_eq!(good(a.whole(0), "read"), text.as_bytes(), "method {method}");
    }
}

/// Nobody may hear that such a file is no archive, or that it is damaged.
#[test]
fn files_packed_in_a_way_that_is_unknown_here() {
    let s = Scratch::new("unknown-way");
    save(s.join("a.txt.lz"), b"LZIP\x01\x0c and what follows");
    fails(open_with(s.join("a.txt.lz"), ""), Errc::Unsupported, "LZIP");
}

/// Runs in a process of its own, as nothing can bring 7z.dll back.
#[test]
fn nor_without_the_other_library() {
    const WITHOUT: &str = "FURL_WITHOUT_7ZIP";
    // The variable decides, and nothing else: a process that has it never starts another one.
    if std::env::var_os(WITHOUT).is_none() {
        let own = std::env::current_exe().unwrap();
        let r =
            Command::new(own).args(["--exact", "nor_without_the_other_library"]).env(WITHOUT, "1").output().unwrap();
        return assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stdout));
    }
    let s = Scratch::new("neither");
    save(s.join("in/a.txt"), "content");
    for name in ["a.7z", "a.tar.xz", "a.tar.bz2", "a.tar.zst"] {
        assert!(!can_be_made(name), "{name}");
        let e = pack(s.join(name), &s.join("in"), &CreateOptions::default()).expect_err(name);
        let missing = if name.ends_with("zst") { "ZST" } else { "7z." };
        assert!(e.code == Errc::Unsupported && e.detail.contains(missing), "{name}: {e:?}");
        assert!(!s.join(name).exists());
    }
    // what needs no more than the old library, or nothing
    for (name, level) in
        [("a.7z", Level::Store), ("a.tar", Level::Fast), ("a.tar.gz", Level::Fast), ("a.zip", Level::Fast)]
    {
        good(pack(s.join(name), &s.join("in"), &at_level(level)), name);
    }
}

/// Names that the library of Windows 10 refuses, those that stand in another place, and folders.
#[test]
fn names_of_all_kinds() {
    let s = Scratch::new("all-names");
    let long = |c: &str, n: usize| c.repeat(n);
    let mut names: Vec<String> =
        ["Käfer.txt", "звіт.txt", "日本/語.txt", "🐞.txt", "sp ace/ä b", "שלום/עולם.txt", "plain.txt", "a=b\u{a0}c"]
            .map(String::from)
            .into();
    names.extend([long("n", 101), long("ж", 120), long("🐞", 60), long("d", 90) + "/" + &long("f", 90)]);
    names.push([long("one", 40), long("два", 40), long("三", 40), "end".into()].join("/"));
    names.push([long("a", 99), long("b", 99), long("c", 99)].join("/"));
    let folder = s.join("in");
    for name in &names {
        save(folder.join(name), name.as_bytes());
    }
    std::fs::create_dir_all(folder.join("порожня/тека")).unwrap();
    let tree = look(&folder);
    let kinds = ["a.tar", "a.tar.gz", "a.tar.xz", "a.tar.bz2", "a.7z", "a.zip"];
    for name in kinds.into_iter().filter(|name| can_be_made(name)) {
        let archive = s.join(name);
        good(pack(&archive, &folder, &CreateOptions::default()), name);
        let u = UpdateRequest {
            add: vec![input(folder.join("🐞.txt"), "новий 🐞.txt")],
            remove: vec!["日本".into()],
            ..Default::default()
        };
        for what in ["new", "changed"] {
            let what = format!("{name}, {what}");
            let a = good(open_with(&archive, ""), &what);
            good(a.check(), &what);
            let to = s.fresh();
            good(a.extract_all(&to), &what);
            let mut want = tree.clone();
            if what.ends_with("changed") {
                want.retain(|n, _| !n.starts_with("日本"));
                want.insert("новий 🐞.txt".into(), tree["🐞.txt"].clone());
            }
            let there = look(&to);
            let missing: Vec<&String> = want.keys().filter(|n| !there.contains_key(*n)).collect();
            assert!(missing.is_empty() && there.len() == want.len(), "{what}: without {missing:?}");
            same_files(&files_in(&to), &files_of(&want, &folder), &what);
            drop(a);
            if what.ends_with("new") {
                good(change(&archive, &u, &CreateOptions::default()), &what);
            }
        }
    }
}
fn files_of(tree: &Tree, folder: &Path) -> Files {
    let source = |name: &str| load(folder.join(if name == "новий 🐞.txt" { "🐞.txt" } else { name }));
    tree.iter().filter(|(_, x)| !x.folder).map(|(name, _)| (name.clone(), source(name))).collect()
}

/// Around the size of what is packed at once, at every level.
#[test]
fn files_of_several_parts() {
    let s = Scratch::new("many-parts");
    let mut content = Content::new("parts");
    // bzip2 has parts of 3,600,000 bytes at all levels
    let (xz, bzip2) = (&["a.7z", "a.tar.xz"][..], &["a.tar.bz2"][..]);
    let ways = [
        (Level::Fast, 3 << 20, xz),
        (Level::Fast, 3_600_000, bzip2),
        (Level::Balanced, 16 << 20, xz),
        (Level::Maximum, 64 << 20, xz),
    ];
    for (level, part, names) in ways {
        if quick() && level != Level::Fast {
            continue;
        }
        let one = content.make(Kind::Mixed, 1 << 20);
        // a TAR archive has 2,048 bytes more than its one file
        for size in [part - 1, part, part + 1, part - 2048, part - 2047, 2 * part + 12345] {
            let mut data: Vec<u8> = one.iter().copied().cycle().take(size).collect();
            data.chunks_mut(1 << 20).enumerate().for_each(|(i, x)| x[0] = i as u8);
            save(s.join("in/large"), &data);
            for name in names.iter().filter(|name| can_be_made(name)) {
                let what = format!("{name}, {level:?}, {size} bytes");
                let made = [1, 5].map(|threads| {
                    let o = CreateOptions { threads, level, ..Default::default() };
                    good(pack(s.join(name), &s.join("in"), &o), &what);
                    load(s.join(name))
                });
                assert!(made[0] == made[1], "{what}: depends on the number of threads");
                let a = good(open_with(s.join(name), ""), &what);
                assert!(good(a.whole(0), &what) == data, "{what}: something else comes out");
                good(a.check(), &what);
            }
        }
    }
}

/// Packing stops soon, also in the middle of a part.
#[test]
fn stopping_the_other_library() {
    assert!(old_library());
    start(); // there is no folder that would see to it
    if !with_7zip() {
        return println!("there is no 7-Zip here");
    }
    let data = Content::new("stop").make(Kind::Text, 12_000_000);
    for method in [Method::Lzma2, Method::Bzip2] {
        in_time(Duration::from_secs(2), &format!("{method:?}: stopping"), || {
            let stop = StopToken::new();
            std::thread::scope(|scope| {
                let work = scope.spawn(|| pack_part(method, Level::Maximum, &data, &stop).map(|x| x.len()));
                std::thread::sleep(Duration::from_millis(100));
                stop.stop();
                let asked = Instant::now();
                assert!(work.join().unwrap().is_err(), "{method:?}: it was over before");
                println!("{method:?}: {:?}", asked.elapsed());
                asked.elapsed()
            })
        });
    }
}
