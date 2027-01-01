//! ZPAQ archives, which Furl unpacks all by itself. Some come from zpaq and zpaqfranz (`others/zpaq.py`), and the rest is put together by hand, with models and programs of our own.
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use furl_engine::archive::io::{BadDisk, HAS_LINKS, HAS_MODES, pretend_bad, repair};
use furl_engine::base::sha1::sha1;
use furl_engine::codec::zpaq::{Known, Machine, Plan, Reader, Source};
use furl_engine::*;
use furl_tests::zpaq::*;
use furl_tests::*;

use super::{expect, just, of, salvage};

fn others(name: &str) -> PathBuf {
    Path::new("tests/others").join(name)
}
/// What is in the files of these archives, as `others/zpaq.py` has it.
fn text(first: usize, count: usize) -> Vec<u8> {
    (first..first + count)
        .flat_map(|i| format!("{i} times {} is {}\n", i * i % 97, i * i * i % 1009).into_bytes())
        .collect()
}
fn code(count: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in 0..count {
        out.extend([0x55, 0x8b, 0xec, (i % 7) as u8, 0xe8]);
        out.extend((40 * (i % 3) as i32 - out.len() as i32 - 4).to_le_bytes());
    }
    out
}
/// The files of a version.
fn version(s: &Scratch, archive: &Path, password: &str, number: u32, want: &Files) -> Box<dyn Archive> {
    let what = format!("{}, version {number}", archive.display());
    let a = good(open_version(archive, password, number, &never()), &what);
    assert_eq!(a.info().version, number, "{what}");
    let to = s.fresh();
    let r = good(a.extract_all(&to), &what);
    assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
    same_files(&files_in(&to), want, &what);
    remove_all(&to).unwrap();
    good(a.check(), &what);
    a
}

/// LZ77 in bits and in bytes, block sorts and calls in programs, all of them for small and for large blocks: of each program that zpaq has for its transforms there is a file in there.
#[test]
fn every_program_of_zpaq() {
    let s = Scratch::new("zpaq-programs");
    let both = [text(1, 12), code(12)].concat();
    let want = files((0..23).map(|n| (format!("{n:02}"), &both)));
    let a = expect(&s, &others("programs.zpaq"), of(&want, Format::Other), "made by zpaq");
    let i = a.info();
    assert_eq!((&i.format_name[..], i.versions.len(), i.has_checksums, i.can_change), ("ZPAQ", 0, true, false));
    let entry = &a.entries()[7];
    assert!(entry.modified == 133_802_064_000_000_000 && entry.packed > 200, "{entry:?}");

    // what is done in place of the programs, and what they do themselves
    let bytes = load(others("programs.zpaq"));
    for is_short in [true, false] {
        let mut r = Reader::new(&bytes[..]);
        if !is_short {
            r = r.without_shortcuts();
        }
        let mut count = 0;
        while r.block().unwrap() {
            while r.segment().unwrap().is_some() {
                let mut out = Vec::new();
                r.unpack(&mut |data| {
                    out.extend_from_slice(data);
                    Ok(())
                })
                .unwrap();
                assert!(out == both, "file {count}, shortcuts: {is_short}");
                assert_eq!(r.sum().unwrap(), Some(sha1(&both)));
                count += 1;
            }
        }
        assert_eq!(count, 23);
    }
}

/// All parts that a model can have. The first block is from the development tool of zpaq, with several files one behind the other.
#[test]
fn models_of_zpaq() {
    let s = Scratch::new("zpaq-models");
    let want = files([("a", text(100, 40)), ("b", code(40)), ("c", text(120, 40))]);
    let a = expect(&s, &others("models.zpaq"), of(&want, Format::Other), "made by zpaqd and zpaq");
    // two of them are in there twice, and a test looks at all
    assert_eq!(good(a.check(), "test").files, 5);
    let mut bytes = load(others("models.zpaq"));
    bytes[900] ^= 1;
    save(s.join("bad.zpaq"), &bytes);
    fails(open_with(s.join("bad.zpaq"), "").and_then(|a| a.check()), Errc::Corrupt, "damaged");
}

/// What `zpaq.py` does to its files: three versions, or two of them. `forgets`: files that are gone are not in the next version. zpaqfranz only does that if somebody asks for it.
fn steps(forgets: bool) -> [Files; 3] {
    let first = files([
        ("f/a.txt", text(1, 60)),
        ("f/b.bin", code(60)),
        ("f/goes", b"goes".to_vec()),
        ("f/ä 日本 😀.txt", b"names".to_vec()),
        ("f/empty", Vec::new()),
        ("f/sub/same", text(500, 30)),
    ]);
    let mut second = first.clone();
    second.insert("f/a.txt".into(), [text(1, 60), text(200, 30)].concat());
    second.insert("f/moved/b.bin".into(), code(60));
    if forgets {
        second.remove("f/goes");
        second.remove("f/b.bin");
    }
    let mut third = second.clone();
    third.insert("f/goes".into(), b"is back".to_vec());
    if forgets {
        third.remove("f/sub/same");
    }
    third.insert("f/empty".into(), b"no more".to_vec());
    [first, second, third]
}

#[test]
fn versions_of_zpaq() {
    let s = Scratch::new("zpaq-versions");
    let archive = others("versions.zpaq");
    let steps = steps(true);
    let a = expect(&s, &archive, of(&steps[2], Format::Other), "the latest version");
    let i = a.info();
    assert_eq!((i.version, i.versions.len(), i.folders, i.can_change, i.damaged), (3, 3, 2, false, false));
    let sizes: Vec<u64> = steps.iter().map(|x| x.values().map(|d| d.len() as u64).sum()).collect();
    let bytes = fs::metadata(&archive).unwrap().len();
    assert_eq!(i.versions.iter().map(|v| v.added).sum::<u64>(), bytes);
    let mut before = 0;
    for (v, files) in i.versions.iter().zip(&steps) {
        assert_eq!((v.files as usize, v.bytes), (files.len(), sizes[v.number as usize - 1]), "{v:?}");
        assert!(v.created > before && v.read != 0 && v.read <= v.bytes, "{v:?}");
        before = v.created;
    }
    let all: Vec<_> = (1..4).map(|n| version(&s, &archive, "", n, &steps[n as usize - 1])).collect();
    let names = |a: &dyn Archive, b: &dyn Archive| -> Vec<(Change, String)> {
        let all = good(differences(a, b, &never()), "differences");
        all.iter()
            .map(|d| {
                (
                    d.change,
                    d.after.map_or_else(|| &a.entries()[d.before.unwrap() as usize], |i| &b.entries()[i as usize]),
                )
            })
            .map(|(change, e)| (change, e.path.clone()))
            .collect()
    };
    let is = |all: &[(Change, &str)]| all.iter().map(|(c, n)| (*c, n.to_string())).collect::<Vec<_>>();
    use Change::*;
    assert_eq!(names(&*all[0], &*all[1]), is(&[(Changed, "f/a.txt"), (Gone, "f/goes"), (Moved, "f/moved/b.bin")]));
    assert_eq!(names(&*all[1], &*all[2]), is(&[(Changed, "f/empty"), (New, "f/goes"), (Gone, "f/sub/same")]));
    assert_eq!(names(&*all[2], &*a), []);
    // a test of all versions looks at everything that has ever been in there
    assert_eq!(good(a.check(), "all versions").files, 6 + 2 + 2);
    for n in [0, 4] {
        fails(open_version(&archive, "", n, &never()), Errc::InvalidArgument, "a version that is not there");
    }
    fails(open_version(&others("models.zpaq"), "", 1, &never()), Errc::InvalidArgument, "none at all");
}

/// Its own checksums, comments, and Zstandard.
#[test]
fn archives_of_zpaqfranz() {
    let s = Scratch::new("zpaqfranz");
    let archive = others("zpaqfranz.zpaq");
    let mut steps = steps(false).to_vec();
    let mut last = steps[2].clone();
    last.insert("f/long.txt".into(), text(1000, 90).repeat(9));
    steps.push(last);
    let a = expect(&s, &archive, of(&steps[3], Format::Other), "made by zpaqfranz");
    let comments: Vec<&str> = a.info().versions.iter().map(|v| &v.comment[..]).collect();
    assert_eq!(comments, ["step 0", "step 1", "step 2", "a long one"]);
    for (n, files) in (1..).zip(&steps) {
        version(&s, &archive, "", n, files);
    }
    // the same without shortcuts, above all for Zstandard
    let bytes = load(&archive);
    let unpacked = |mut r: Reader<&[u8]>| {
        let mut out = Vec::new();
        while r.block().unwrap() {
            while r.segment().unwrap().is_some() {
                r.unpack(&mut |data| {
                    out.extend_from_slice(data);
                    Ok(())
                })
                .unwrap();
                r.sum().unwrap();
            }
        }
        out
    };
    assert!(unpacked(Reader::new(&bytes[..])) == unpacked(Reader::new(&bytes[..]).without_shortcuts()));
}

/// Encrypted, and in two files. Whichever of them somebody opens, it is the same archive.
#[test]
fn a_secret_in_two_parts() {
    let s = Scratch::new("zpaq-parts");
    let steps = steps(true);
    for n in [1, 2] {
        save(s.join(format!("secret_{n}.zpaq")), load(others(&format!("secret_{n}.zpaq"))));
    }
    let [one, two] = [1, 2].map(|n| s.join(format!("secret_{n}.zpaq")));
    for path in [&one, &two] {
        let e = super::Expected { password: "secret", ..of(&steps[1], Format::Other) };
        let a = expect(&s, path, e, "both parts");
        assert!(a.info().encrypted && a.info().versions.len() == 2);
        assert_eq!(a.info().bytes_packed, (load(&one).len() + load(&two).len()) as u64);
        version(&s, path, "secret", 1, &steps[0]);
        fails(open_with(path, ""), Errc::PasswordRequired, "no password");
        fails(open_with(path, "Secret"), Errc::WrongPassword, "another password");
    }
    // the second one alone cannot be read, and of the first one only the first version is there
    let lonely = s.join("lonely");
    save(lonely.join("secret_1.zpaq"), load(&one));
    let e = super::Expected { password: "secret", ..of(&steps[0], Format::Other) };
    expect(&s, &lonely.join("secret_1.zpaq"), e, "the first part");
    fs::remove_file(lonely.join("secret_1.zpaq")).unwrap();
    save(lonely.join("secret_2.zpaq"), load(&two));
    fails(open_with(lonely.join("secret_2.zpaq"), "secret"), Errc::WrongPassword, "the second part");
    // what is called like that and is no archive at all
    save(s.join("a.zpaq"), "short");
    fails(open_with(s.join("a.zpaq"), "secret"), Errc::NotAnArchive, "no archive");
}

// ---- by hand

/// Calls look(0), look(1) and so on, eight at the same time.
fn side_by_side(count: usize, look: impl Fn(usize) + Sync) {
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                while let n = next.fetch_add(1, Ordering::Relaxed)
                    && n < count
                {
                    look(n);
                }
            });
        }
    });
}
/// Some versions of a folder: files come, change, move and go.
fn many_versions(j: &mut Journal, count: usize, content: &mut Content) -> Vec<Files> {
    let mut all: Vec<Files> = Vec::new();
    let mut now = Files::new();
    for v in 0..count {
        let mut steps: Vec<(String, Option<Vec<u8>>)> = Vec::new();
        for i in 0..5 {
            let kind = [Kind::Random, Kind::Text, Kind::Code, Kind::Mixed][content.rng.below(4)];
            let size = content.rng.below(30_000);
            steps.push((format!("dir/{}.dat", (v * 3 + i) % 9), Some(content.make(kind, size))));
        }
        if v != 0 {
            let names: Vec<String> = now.keys().cloned().collect();
            let gone = content.rng.pick(&names).clone();
            let other = content.rng.pick(&names).clone();
            steps.retain(|x| x.0 != gone);
            steps.push((format!("moved {v}"), Some(now[&other].clone())));
            steps.push((gone, None));
        }
        let steps: Vec<Step> = steps
            .iter()
            .map(|(name, data)| data.as_ref().map_or(Step::Delete(name), |data| Step::Put(name, data)))
            .collect();
        for step in &steps {
            match *step {
                Step::Put(name, data) => _ = now.insert(name.into(), data.to_vec()),
                Step::Delete(name) => _ = now.remove(name),
                Step::PutWith(..) => {}
            }
        }
        j.version(&steps);
        all.push(now.clone());
    }
    all
}
#[test]
fn versions_by_hand() {
    let s = Scratch::new("zpaq-by-hand");
    let ways = [
        ("stored", How::default()),
        ("a model", How { plan: some_model(), ..Default::default() }),
        ("no tags and no checksums", How { no_tag: true, no_sum: true, ..Default::default() }),
        (
            "a program",
            How {
                program: Some((program(ADD_ONE), |d| d.iter().map(|b| b.wrapping_sub(1)).collect())),
                ..Default::default()
            },
        ),
    ];
    side_by_side(ways.len(), |n| {
        let ((what, data), archive) = (&ways[n], s.fresh().join("a.zpaq"));
        let mut content = Content::new(&format!("zpaq-by-hand-{n}"));
        let mut j = Journal { data: data.clone(), lists: data.clone(), ..Default::default() };
        let all = many_versions(&mut j, 4, &mut content);
        save(&archive, &j.bytes);
        let a = expect(&s, &archive, just(&all[3]), what);
        assert_eq!(a.info().versions.len(), 4, "{what}");
        for (n, files) in (1..).zip(&all) {
            version(&s, &archive, "", n, files);
        }
        // a backup that somebody has stopped leaves nothing behind that anybody hears of
        let whole = j.bytes.len();
        j.unfinished(&[Step::Put("never", &content.make(Kind::Random, 50_000))]);
        assert!(j.bytes.len() > whole + 40_000);
        save(&archive, &j.bytes);
        expect(&s, &archive, just(&all[3]), &format!("{what}, and an unfinished version"));
        save(&archive, encrypted(&j.bytes, "ä"));
        expect(&s, &archive, super::Expected { password: "ä", ..just(&all[3]) }, &format!("{what}, encrypted"));
    });
    // nothing but the beginning of the very first one
    let archive = s.join("a.zpaq");
    let mut j = Journal::default();
    j.unfinished(&[Step::Put("never", b"never")]);
    save(&archive, &j.bytes);
    let nothing = Files::new();
    expect(&s, &archive, just(&nothing), "nothing is finished");
}
/// Everything that comes out is one more than what comes in.
const ADD_ONE: &str = "a>255 jt 2 a++ out halt";

/// Dates, marks of Windows and rights of Linux, names that others would take for something else, and what is no file.
#[test]
fn what_stands_with_files() {
    let s = Scratch::new("zpaq-attributes");
    let mut j = Journal::default();
    let when = 20_240_229_235_958;
    let link = [b'u', 0xff, 0xa1]; // 0o120777
    let pipe = [b'u', 0xa4, 0x11];
    j.version(&[
        Step::PutWith("C:/Users/x/hidden.txt", b"hidden", when, b"w\x22\0\0\0"),
        Step::PutWith("/usr/bin/run", b"#!", when, b"u\xed\x81"),
        Step::PutWith("zpaqfranz", b"more", when, &[&b"w\x21\0\0\0\0\0\0"[..], &[7; 50]].concat()),
        Step::PutWith("folder/", b"", when, b"w\x10\0\0\0"),
        Step::PutWith("no date/a", b"1", 99_999_999_999_999, b""),
        Step::PutWith("link", b"folder/to", when, &link),
        Step::PutWith("pipe", b"", when, &pipe),
        Step::Put("note.txt", b"note"),
        Step::Put("note.txt:Zone.Identifier:$DATA", b"[ZoneTransfer]"),
        Step::Put("note.txt:summary:$DATA", b"of the note"),
        Step::Put("../../out", b"out"),
    ]);
    save(s.join("a.zpaq"), &j.bytes);
    let a = good(open_with(s.join("a.zpaq"), ""), "open");
    let to = s.fresh();
    let r = good(a.extract_all(&to), "extract");
    let refused = if HAS_LINKS { 1 } else { 2 };
    assert_eq!(r.skipped.len(), refused, "{:?}", r.skipped);
    assert!(r.skipped.iter().all(|x| x.reason.code == Errc::Unsupported));
    let there = files_in(&to);
    let find = |end: &str| there.iter().find(|(name, _)| name.ends_with(end)).map(|(_, data)| &data[..]);
    assert_eq!(find("Users/x/hidden.txt"), Some(&b"hidden"[..]));
    assert_eq!(find("usr/bin/run"), Some(&b"#!"[..]));
    assert_eq!(find("note.txt"), Some(&b"note"[..]));
    assert_eq!(find("summary"), Some(&b"of the note"[..]));
    assert_eq!(find("/out"), Some(&b"out"[..]));
    assert!(find("Identifier").is_none() && there.len() == 7 + usize::from(HAS_LINKS), "{:?}", there.keys());
    let entry = |end: &str| a.entries().iter().find(|e| e.path.ends_with(end)).unwrap();
    // 2024-02-29 23:59:58
    assert_eq!((entry("hidden.txt").modified, entry("no date/a").modified), (133_537_247_980_000_000, 0));
    assert_eq!((entry("hidden.txt").attributes & 7, entry("zpaqfranz").attributes & 7), (2, 1));
    if HAS_MODES {
        assert_eq!(entry("run").attributes >> 16, 0o100755);
    }
    assert!(entry("folder").is_folder());
}

/// The older kind: files are segments, several in a block or several for a file, and nothing but their comments says how large they are.
#[test]
fn files_one_behind_the_other() {
    let s = Scratch::new("zpaq-stream");
    let mut c = Content::new("zpaq-stream");
    let (a, b) = (c.make(Kind::Text, 8_000), c.make(Kind::Mixed, 30_000));
    let modelled = How { plan: some_model(), ..Default::default() };
    let size = |data: &[u8]| data.len().to_string();
    let date = |data: &[u8]| format!("{} 20240229235958 w1", data.len());
    let path = s.join("some.zpaq");
    let is = |bytes: &[u8], want: &[(&str, &[u8])], what: &str| {
        save(&path, bytes);
        expect(&s, &path, just(&files(want.iter().copied())), what)
    };
    for how in [How::default(), modelled.clone()] {
        let nothing = &b""[..];
        let both = segments(&[("a", &size(&a), &a), ("dir\\e", "0", nothing), ("b", &date(&b), &b)], &how);
        let x = is(&both, &[("a", &a), ("dir/e", nothing), ("b", &b)], "several in a block");
        let entry = x.entries().iter().find(|e| e.path == "b").unwrap();
        assert_eq!((entry.modified, entry.attributes & 7), (133_537_247_980_000_000, 1));
        // a file goes on in the next segment or block if that has no name
        let (first, rest) = b.split_at(13_000);
        let parts = [
            block("b", &size(first), first, &how),
            segments(&[("", &size(&rest[..9]), &rest[..9]), ("", &size(&rest[9..]), &rest[9..])], &how),
            block("a", &size(&a), &a, &how),
        ];
        is(&parts.concat(), &[("a", &a), ("b", &b)], "one in several blocks");
        // nobody says how large they are
        let silent = segments(&[("a", "", &a), ("", "more of it", &a), ("b", "x", &b)], &how);
        is(&silent, &[("a", &[&a[..], &a].concat()), ("b", &b)], "no sizes");
        // it only looks like a size
        let strange = block("a", "2024 was a good year", &a, &how);
        save(&path, &strange);
        let x = good(open_with(&path, ""), "a strange comment");
        let to = s.fresh();
        good(x.extract_all(&to), "a strange comment");
        same_files(&files_in(&to), &files([("a", &a)]), "a strange comment");
        // nobody knows how old it is, so it is as old as it is here
        let age = fs::metadata(to.join("a")).unwrap().modified().unwrap().elapsed().unwrap_or_default();
        assert!(x.entries()[0].modified == 0 && age < Duration::from_secs(3600), "{age:?}");
        good(x.check(), "a strange comment");
        assert!(x.whole(0).is_err(), "nobody knows how much memory that takes");
        // the newest file of a name counts
        let again = [block("a", &size(&a), &a, &how), block("a", &size(&b), &b, &how)].concat();
        is(&again, &[("a", &b)], "twice");
        // without a name it is called like the archive
        is(&block("", &size(&a), &a, &How { no_tag: true, ..how.clone() }), &[("some", &a)], "no name");
        let x = is(&block("a", &size(&a), &a, &How { no_sum: true, ..how.clone() }), &[("a", &a)], "no checksum");
        assert!(!x.info().has_checksums);
    }
    // some file that has begun may have lost its middle
    let (one, two) = (block("a", &size(&a), &a, &modelled), block("", &size(&a), &a, &modelled));
    let mut bad = two.clone();
    bad[14] = 7;
    save(&path, [&one[..], &bad, &two, &block("b", &size(&b), &b, &modelled)].concat());
    let x = good(open_with(&path, ""), "a hole");
    assert!(x.info().damaged);
    fails(x.check(), Errc::Corrupt, "a hole");
    assert_eq!(salvage(&s, &*x), (files([("b", &b)]), true));
}

/// Whatever is damaged, all files that have nothing to do with it come out, in every version.
#[test]
fn damaged_blocks() {
    let s = Scratch::new("zpaq-damage");
    let mut c = Content::new("zpaq-damage");
    let mut j = Journal { block: 12_000, ..Default::default() };
    let all = many_versions(&mut j, 3, &mut c);
    let (blocks, original) = (j.blocks, j.bytes);
    let count = |k: u8| blocks.iter().filter(|b| b.0 == k).count();
    assert!(b"cdhi".iter().all(|&k| count(k) >= 3), "{blocks:?}");
    side_by_side(blocks.len(), |n| {
        let ((kind, range), path) = (&blocks[n], s.fresh().join("a.zpaq"));
        for (what, at) in [("the tag", 3), ("the head", 17), ("the name", 32), ("the middle", range.len() / 2)] {
            let what = format!("block {n}, {}, {what}", char::from(*kind));
            let mut bytes = original.clone();
            bytes[range.start + at] ^= 0x10;
            save(&path, &bytes);
            let a = match open_with(&path, "") {
                Ok(a) => a,
                Err(e) => panic!("{what}: {e}"),
            };
            let (there, complaint) = salvage(&s, &*a);
            let newest = a.info().versions.len();
            let want = &all[newest.clamp(1, 3) - 1];
            for (name, data) in &there {
                assert!(all.iter().any(|v| v.get(name) == Some(data)), "{what}: {name} is wrong");
            }
            fails(a.check(), Errc::Corrupt, &what);
            // lists of pieces can be made again, and the heads of versions are only a shorter way to the lists
            if matches!(kind, b'c' | b'h') {
                assert_eq!(newest, 3, "{what}");
                same_files(&there, want, &what);
            } else {
                assert!(complaint || a.info().versions.len() < 3 || kind == &b'd', "{what}: nobody hears of it");
            }
            if *kind == b'd' {
                // nothing but this block is lost
                assert!(newest == 3 && there.len() + 7 > want.len(), "{what}: {} of {}", there.len(), want.len());
            }
        }
    });
}

/// Whatever comes behind a place is gone. The versions in front of it are not.
#[test]
fn archives_that_end_too_early() {
    let s = Scratch::new("zpaq-cut");
    let mut c = Content::new("zpaq-cut");
    let mut j = Journal { data: How { plan: some_model(), ..Default::default() }, ..Default::default() };
    let all = many_versions(&mut j, 3, &mut c);
    let ends: Vec<usize> = j.of(b'i').iter().map(|r| r.end).collect();
    // as long as nothing says that a version begins here, this could be more of the one before
    let (heads, bytes) = (j.of(b'c'), j.bytes);
    let is_open = |cut: usize| heads.iter().any(|r| (r.start + 1..r.start + 58).contains(&cut));
    let cuts = (1..60).map(|n| bytes.len() * n / 60 + n % 7).chain(ends.iter().flat_map(|e| [e - 1, *e]));
    let cuts: Vec<usize> = cuts.collect();
    side_by_side(cuts.len(), |n| {
        let (cut, path) = (cuts[n], s.fresh().join("a.zpaq"));
        let what = format!("{cut} of {} bytes", bytes.len());
        save(&path, &bytes[..cut]);
        let complete = ends.iter().filter(|&&e| e <= cut).count();
        let is_whole = ends.contains(&cut);
        let a = match open_with(&path, "") {
            Ok(a) => a,
            Err(e) => {
                assert!(complete == 0 && matches!(e.code, Errc::Corrupt | Errc::NotAnArchive), "{what}: {e:?}");
                return;
            }
        };
        assert_eq!((a.info().versions.len(), a.info().damaged), (complete, !is_whole), "{what}");
        let (there, complaint) = salvage(&s, &*a);
        assert_eq!(complaint, !is_whole, "{what}");
        same_files(&there, &all[complete - 1], &what);
        if !is_whole {
            fails(a.check(), Errc::Corrupt, &what);
        }
        for n in 1..=complete - usize::from(is_open(cut)) {
            version(&s, &path, "", n as u32, &all[n - 1]);
        }
    });
}

/// `zpaq a "x_???.zpaq"` writes every version into a file of its own.
#[test]
fn archives_in_many_parts() {
    let s = Scratch::new("zpaq-many-parts");
    let mut c = Content::new("zpaq-many-parts");
    let mut j = Journal::default();
    let all = many_versions(&mut j, 11, &mut c);
    let begins: Vec<usize> = j.of(b'c').iter().map(|r| r.start).chain([j.bytes.len()]).collect();
    let (plain, secret) = (j.bytes.clone(), encrypted(&j.bytes, "x"));
    for (names, password) in [("x_{:03}.zpaq", ""), ("x{}.zpaq", ""), ("Teil {:02} von allen.zpaq", "x")] {
        let folder = s.fresh();
        let name = |n: usize| {
            let digits = names.split(['{', '}']).nth(1).unwrap().trim_start_matches([':', '0']);
            let number = format!("{n:0width$}", width = digits.parse().unwrap_or(1));
            folder.join([names.split('{').next().unwrap(), &number, names.split('}').nth(1).unwrap()].concat())
        };
        let (bytes, shift) = if password.is_empty() { (&plain, 0) } else { (&secret, 32) };
        for n in 0..11 {
            let begin = if n == 0 { 0 } else { begins[n] + shift };
            save(name(n + 1), &bytes[begin..begins[n + 1] + shift]);
        }
        for n in [1, 2, 10, 11] {
            let what = format!("{}, part {n}", name(n).display());
            let e = super::Expected { password, ..just(&all[10]) };
            let a = expect(&s, &name(n), e, &what);
            assert_eq!((a.info().versions.len(), a.info().bytes_packed), (11, bytes.len() as u64), "{what}");
        }
        version(&s, &name(5), password, 3, &all[2]);
        // extracting never writes over a part, whichever was opened
        // one is missing: what comes before it is there, and from the ones behind it nobody can tell anything
        fs::remove_file(name(8)).unwrap();
        let a = good(open_with(name(1), password), "without part 8");
        assert!(a.info().damaged && a.info().flaw.contains("8") && a.info().versions.len() == 7, "{:?}", a.info().flaw);
        assert_eq!(salvage(&s, &*a), (all[6].clone(), true));
        let e = fails(open_with(name(9), password), Errc::NotFound, "part 9 without part 8");
        assert_eq!(e.path, name(8));
        // another archive has its number
        let mut other = Journal::default();
        let one = b"nothing to do with the others";
        other.version(&[Step::Put("one", one)]);
        let bytes = if password.is_empty() { other.bytes.clone() } else { encrypted(&other.bytes, password) };
        save(name(8), &bytes);
        let want = files([("one", one)]);
        expect(&s, &name(8), super::Expected { password, ..just(&want) }, "an archive of its own");
        let a = good(open_with(name(7), password), "in front of it");
        assert_eq!((a.info().versions.len(), a.info().damaged), (7, true), "{password:?}");
        assert!(a.info().flaw.contains("continue"), "the parts behind that one would belong to this archive");
        // and one that is damaged
        save(name(8), vec![7; 5000]);
        let a = good(open_with(name(7), password), "in front of a damaged one");
        assert!(a.info().damaged && a.info().flaw.contains("continue"), "{:?}", a.info().flaw);
    }
}

/// An archive in one part for each version. Returns what is in them.
fn save_parts(paths: &[PathBuf], password: &str, about: &str) -> Vec<Files> {
    let mut j = Journal { date: 20_260_101_000_000 + about.len() as u64, ..Default::default() };
    let (mut all, mut now) = (Vec::new(), Files::new());
    for n in 1..=paths.len() {
        let data = format!("{about}, version {n}").into_bytes();
        j.version(&[Step::Put(about, &data)]);
        now.insert(about.into(), data);
        all.push(now.clone());
    }
    let mut begins: Vec<usize> = j.of(b'c').iter().map(|r| r.start).chain([j.bytes.len()]).collect();
    let bytes = if password.is_empty() { j.bytes } else { encrypted(&j.bytes, password) };
    if !password.is_empty() {
        begins[1..].iter_mut().for_each(|at| *at += 32);
    }
    paths.iter().zip(begins.windows(2)).for_each(|(path, x)| save(path, &bytes[x[0]..x[1]]));
    all
}
/// Whoever opens a file gets the archive that it belongs to, and nothing else, whatever lies next to it and is called nearly the same.
#[test]
fn archives_with_similar_names() {
    let s = Scratch::new("zpaq-similar");
    let names = |all: &[&str]| -> Vec<PathBuf> { all.iter().map(|name| s.join(name)).collect() };
    let opens = |path: &Path, password: &str, want: &Files, versions: usize| {
        let what = path.display().to_string();
        let a = expect(&s, path, super::Expected { password, ..just(want) }, &what);
        assert_eq!((a.info().versions.len(), &a.info().flaw[..]), (versions, ""), "{what}");
    };
    // one by itself, next to two that belong together: with a zero in its name it is not the second one of these
    let single = save_parts(&names(&["logs_02.zpaq"]), "", "single").remove(0);
    let pair = save_parts(&names(&["logs_1.zpaq", "logs_2.zpaq"]), "", "pair");
    opens(&s.join("logs_02.zpaq"), "", &single, 1);
    opens(&s.join("logs_1.zpaq"), "", &pair[1], 2);
    opens(&s.join("logs_2.zpaq"), "", &pair[1], 2);
    // two series that only differ in their zeros
    let padded = names(&["b01.zpaq", "b02.zpaq", "b03.zpaq"]);
    let short = names(&["b1.zpaq", "b2.zpaq"]);
    let (first, second) = (save_parts(&padded, "", "with zeros"), save_parts(&short, "", "without zeros"));
    padded.iter().for_each(|path| opens(path, "", &first[2], 3));
    short.iter().for_each(|path| opens(path, "", &second[1], 2));
    // from 9 to 10 there is one digit more, and then the tenth can belong to either kind. Here it is one by itself, and there it goes on.
    let nine: Vec<PathBuf> = (1..10).map(|n| s.join(format!("c{n}.zpaq"))).collect();
    let nine_versions = save_parts(&nine, "", "nine");
    let tenth = save_parts(&names(&["c10.zpaq"]), "", "the tenth is another one").remove(0);
    opens(&s.join("c10.zpaq"), "", &tenth, 1);
    opens(&nine[8], "", &nine_versions[8], 9);
    let ten: Vec<PathBuf> = (1..11).map(|n| s.join(format!("d{n}.zpaq"))).collect();
    let ten_versions = save_parts(&ten, "", "ten");
    [&ten[0], &ten[8], &ten[9]].into_iter().for_each(|path| opens(path, "", &ten_versions[9], 10));

    // other numbers in the name: any of them may be the one that counts
    let other = names(&["e_0001_x64.zpaq", "e_0002_x64.zpaq", "e_0003_x64.zpaq"]);
    let versions = save_parts(&other, "", "with another number");
    other.iter().for_each(|path| opens(path, "", &versions[2], 3));
    fs::remove_file(&other[1]).unwrap();
    let e = fails(open_with(&other[2], ""), Errc::NotFound, "without the second one");
    assert_eq!(e.path, other[1]);
    // those of 2025 and 2026 have nothing to do with each other
    let years = ["2025_1.zpaq", "2026_1.zpaq"].map(|name| save_parts(&[s.join(name)], "", name).remove(0));
    opens(&s.join("2025_1.zpaq"), "", &years[0], 1);
    opens(&s.join("2026_1.zpaq"), "", &years[1], 1);

    // Nobody knows an encrypted one before he has the password. The one in front of it may be missing, or it has none.
    let report = save_parts(&names(&["f1.zpaq"]), "", "report").remove(0);
    let secret = save_parts(&names(&["f3.zpaq"]), "x", "secret report").remove(0);
    fails(open_with(s.join("f3.zpaq"), ""), Errc::PasswordRequired, "an encrypted one");
    fails(open_with(s.join("f3.zpaq"), "y"), Errc::WrongPassword, "with another password");
    opens(&s.join("f3.zpaq"), "x", &secret, 1);
    // and nobody can tell what it is if it was the first one that he has opened
    let a = good(open_with(s.join("f1.zpaq"), ""), "in front of an encrypted one");
    assert!(a.info().flaw.starts_with("\"f3.zpaq\" is encrypted or damaged"), "{:?}", a.info().flaw);
    assert_eq!(salvage(&s, &*a).0, report);
    let three = names(&["g1.zpaq", "g2.zpaq", "g3.zpaq"]);
    let versions = save_parts(&three, "x", "in three parts");
    opens(&three[2], "x", &versions[2], 3);
    fs::remove_file(&three[1]).unwrap();
    fails(open_with(&three[2], "y"), Errc::WrongPassword, "another password");
    let e = fails(open_with(&three[2], "x"), Errc::NotFound, "without the second one");
    assert_eq!(e.path, three[1]);

    // A later part cannot be older than what is in front of it. Without any contents in the first one nothing else tells.
    let mut j = Journal { date: 20_260_301_000_000, ..Default::default() };
    j.version(&[Step::Put("empty", b"")]);
    save(s.join("h1.zpaq"), &j.bytes);
    let older = save_parts(&names(&["h2.zpaq"]), "", "older").remove(0);
    opens(&s.join("h1.zpaq"), "", &files([("empty", b"")]), 1);
    opens(&s.join("h2.zpaq"), "", &older, 1);
    // somebody was about to write the next part
    save(s.join("h1.zpaq"), &j.bytes);
    save(s.join("h2.zpaq"), "");
    opens(&s.join("h1.zpaq"), "", &files([("empty", b"")]), 1);

    // one without the parts in front of it, whatever it is called
    fs::rename(&ten[4], s.join("the fifth.zpaq")).unwrap();
    let a = good(open_with(s.join("the fifth.zpaq"), ""), "the fifth part");
    assert!(a.info().damaged && a.info().versions.len() == 1);
    assert!(fails(a.check(), Errc::Corrupt, "the fifth part").detail.contains("later part"));
    // a program that unpacks itself, with a number in its name, is no part of anything
    let program = [&handmade::program(0x16000, "any program")[..], &load(&nine[0])].concat();
    save(s.join("setup1.exe"), &program);
    save(s.join("setup2.exe"), &program);
    opens(&s.join("setup2.exe"), "", &nine_versions[0], 1);
}
/// Somebody has stopped while the second part was being written, and it was left there. The third one goes on after the first.
#[test]
fn a_part_that_is_unfinished() {
    let s = Scratch::new("zpaq-part-unfinished");
    let paths = [1, 2, 3].map(|n| s.join(format!("a{n}.zpaq")));
    let make = |second: &dyn Fn(&mut Journal)| -> [Vec<u8>; 2] {
        let mut j = Journal::default();
        j.version(&[Step::Put("a", b"first")]);
        let end = j.bytes.len();
        second(&mut j);
        [j.bytes[..end].to_vec(), j.bytes[end..].to_vec()]
    };
    let [first, stopped] = make(&|j| j.unfinished(&[Step::Put("never", &[7; 9000])]));
    let [_, last] = make(&|j| {
        j.date += 100;
        j.version(&[Step::Put("b", b"last")]);
    });
    save(&paths[0], &first);
    save(&paths[1], &stopped);
    let want = files([("a", "first")]);
    paths[..2].iter().for_each(|path| _ = expect(&s, path, just(&want), "an unfinished part at the end"));
    save(&paths[2], &last);
    let want = files([("a", "first"), ("b", "last")]);
    for path in &paths {
        let a = expect(&s, path, just(&want), "an unfinished part in the middle");
        assert_eq!((a.info().versions.len(), &a.info().flaw[..]), (2, ""));
    }
}
/// Every part has a name that fits, but the one in the middle comes from somewhere else.
#[test]
fn a_part_of_something_else() {
    let s = Scratch::new("zpaq-part-else");
    for password in ["", "x"] {
        let folder = s.fresh();
        let paths: Vec<PathBuf> = (1..5).map(|n| folder.join(format!("a_{n}.zpaq"))).collect();
        let versions = save_parts(&paths, password, "four parts");
        save_parts(&paths[1..2], password, "another one");
        let a = good(open_with(&paths[0], password), "the first");
        assert!(a.info().flaw.contains("doesn't continue") && a.info().versions.len() == 1, "{:?}", a.info());
        assert_eq!(salvage(&s, &*a), (versions[0].clone(), true));
        // the key to an encrypted one lies in the first part, so nothing is to be had of it
        let e = open_with(&paths[3], password).and_then(|a| {
            assert!(password.is_empty() && a.info().damaged && a.info().versions.len() == 1);
            a.check()
        });
        let e = e.err().unwrap();
        assert!(e.detail.starts_with("\"a_2.zpaq\" doesn't belong to this archive"), "{e:?}");
    }
}
/// What an index has of an archive: the heads say that there are no data, and these are left out.
fn index_of(j: &Journal) -> Vec<u8> {
    let mut list = Vec::new();
    for (kind, range) in &j.blocks {
        match kind {
            b'c' => {
                let at = range.start + j.bytes[range.clone()].windows(3).position(|w| w == b"jDC").unwrap();
                let name = String::from_utf8(j.bytes[at..at + 28].to_vec()).unwrap();
                list.extend(block(&name, &format!("8 {MARK}"), &[0; 8], &How::default()));
            }
            b'd' => {}
            _ => list.extend(&j.bytes[range.clone()]),
        }
    }
    list
}
/// In "backup20260001.zpaq" only the last digits say which part it is. Whoever has a file for each day has names like that as well, and each of them is an archive of its own.
#[test]
fn a_year_in_front_of_the_number() {
    let s = Scratch::new("zpaq-year");
    let at = |folder: &str, names: &[&str]| -> Vec<PathBuf> { names.iter().map(|x| s.join(folder).join(x)).collect() };
    for password in ["", "x"] {
        let opens = |path: &Path, want: &Files, versions: usize| {
            let what = format!("{}, password {password:?}", path.display());
            let a = expect(&s, path, super::Expected { password, ..just(want) }, &what);
            assert_eq!((a.info().versions.len(), &a.info().flaw[..]), (versions, ""), "{what}");
        };
        let folder = format!("parts{password}");
        for names in [
            ["backup20260001.zpaq", "backup20260002.zpaq", "backup20260003.zpaq"],
            ["2026-12-301.zpaq", "2026-12-302.zpaq", "2026-12-303.zpaq"],
            ["a2026001 x64.zpaq", "a2026002 x64.zpaq", "a2026003 x64.zpaq"],
        ] {
            let paths = at(&folder, &names);
            let versions = save_parts(&paths, password, names[0]);
            paths.iter().for_each(|path| opens(path, &versions[2], 3));
            version(&s, &paths[2], password, 1, &versions[0]);
            // the last one is missing, or the one in the middle
            fs::remove_file(&paths[1]).unwrap();
            let a = good(open_with(&paths[0], password), names[0]);
            let name = names[1];
            let flaw = &a.info().flaw;
            assert!(a.info().damaged && flaw.starts_with(&format!("\"{name}\" is missing")), "{name}: {flaw:?}");
            let e = open_with(&paths[2], password).err().unwrap_or_else(|| panic!("{name}: nobody misses it"));
            assert_eq!((e.code, &e.path), (Errc::NotFound, &paths[1]), "{name}: {e:?}");
            // Nothing but a later one is left. Whether that is part 303 or part 3 nobody can tell, but no part has a year for its number.
            fs::remove_file(&paths[0]).unwrap();
            let e = open_with(&paths[2], password).err().unwrap_or_else(|| panic!("{name}: nobody misses the others"));
            let is_told = !password.is_empty() || names[0].starts_with("2026-12-30");
            assert!(is_told || (e.code, &e.path) == (Errc::NotFound, &paths[0]), "{name}: {e:?}");
        }
        // an archive for each day, and one for each hour
        let folder = format!("days{password}");
        let days: Vec<String> = (1..=12).map(|day| format!("backup_202612{day:02}.zpaq")).collect();
        let hours: Vec<String> = (0..12).map(|hour| format!("20261230{hour:02}.zpaq")).collect();
        for name in days.iter().chain(&hours) {
            save_parts(&[s.join(&folder).join(name)], password, name);
        }
        for name in days.iter().chain(&hours) {
            let path = s.join(&folder).join(name);
            opens(&path, &files([(&name[..], format!("{name}, version 1"))]), 1);
            if !password.is_empty() {
                let e = fails(open_with(&path, "another"), Errc::WrongPassword, name);
                assert_eq!(e.detail, "", "{name}: nothing is missing");
            }
        }
    }
}
/// Beside the parts lies the list of what is in all of them. Whichever of them somebody opens, he hears that one is missing.
#[test]
fn an_index_that_knows_more() {
    let s = Scratch::new("zpaq-knows-more");
    let mut j = Journal::default();
    let all = many_versions(&mut j, 3, &mut Content::new("zpaq-knows-more"));
    let begins: Vec<usize> = j.of(b'c').iter().map(|r| r.start).chain([j.bytes.len()]).collect();
    let path = |n: usize| s.join(format!("x_{n:02}.zpaq"));
    save(path(0), index_of(&j));
    for n in 1..4 {
        save(path(n), &j.bytes[begins[n - 1]..begins[n]]);
    }
    (0..4).for_each(|n| _ = expect(&s, &path(n), just(&all[2]), "all of them"));
    fs::remove_file(path(3)).unwrap();
    for n in 0..3 {
        let a = good(open_with(path(n), ""), "without the last one");
        let info = a.info();
        assert!(info.damaged && info.flaw.starts_with("\"x_03.zpaq\" is missing"), "part {n}: {:?}", info.flaw);
        assert_eq!(info.versions.len(), 2, "part {n}");
        fails(a.check(), Errc::Corrupt, &format!("part {n}"));
        assert_eq!(salvage(&s, &*a), (all[1].clone(), true), "part {n}");
        // whoever wants the second version does not miss anything
        version(&s, &path(n), "", 2, &all[1]);
    }
    // an index that is older than the last part, or that belongs to something else, is no reason to miss anything
    save(path(3), &j.bytes[begins[2]..]);
    let mut other = Journal::default();
    many_versions(&mut other, 5, &mut Content::new("zpaq-another-index"));
    let older = Journal {
        bytes: j.bytes[..begins[2]].to_vec(),
        blocks: j.blocks.iter().filter(|x| x.1.end <= begins[2]).cloned().collect(),
        ..Default::default()
    };
    for index in [index_of(&older), index_of(&other), b"nothing".to_vec()] {
        save(path(0), index);
        (1..4).for_each(|n| _ = expect(&s, &path(n), just(&all[2]), "with another index"));
    }
}
/// Two archives can begin in the same second, and have the same pieces or none at all. What an index tells of has to be the same all the way: every piece, and what has happened to every file.
#[test]
fn an_index_of_something_else() {
    let s = Scratch::new("zpaq-index-else");
    let (path, neighbour) = (s.join("x_0.zpaq"), s.join("x_1.zpaq"));
    let make = |all: &[&[Step]]| {
        let mut j = Journal::default();
        all.iter().for_each(|steps| j.version(steps));
        j
    };
    let (one, two) = (&b"the contents of a file"[..], &b"and those of another"[..]);
    let itself = [&[Step::Put("a", one), Step::Put("b", two)][..], &[Step::Delete("a"), Step::Put("c", one)]];
    let index = make(&itself);
    save(&path, index_of(&index));
    let want = files([("b", two), ("c", one)]);
    // the archive itself, also with more versions, and with fewer of them
    let more = [itself[0], itself[1], &[Step::Put("d", two)]];
    save(&neighbour, &make(&itself).bytes);
    expect(&s, &path, just(&want), "its archive");
    save(&neighbour, &make(&more).bytes);
    expect(&s, &path, just(&files([("b", two), ("c", one), ("d", two)])), "one version more");
    save(&neighbour, &make(&itself[..1]).bytes);
    let a = good(open_with(&path, ""), "one version less");
    assert!(a.info().flaw.contains("\"x_2.zpaq\" is missing") && a.info().versions.len() == 1, "{:?}", a.info());
    drop(a);
    let others: [(&str, &[&[Step]]); 7] = [
        ("only an empty file", &[&[Step::Put("scratch", b"")]]),
        ("other names", &[&[Step::Put("x", one), Step::Put("y", two)], itself[1]]),
        ("the names have changed places", &[&[Step::Put("b", one), Step::Put("a", two)], itself[1]]),
        ("one file less", &[&[Step::Put("a", one)], itself[1]]),
        ("one file more", &[&[Step::Put("a", one), Step::Put("b", two), Step::Put("z", one)], itself[1]]),
        ("nothing was deleted", &[itself[0], &[Step::Put("c", one)]]),
        ("another date", &[&[Step::PutWith("a", one, 20_010_203_040_506, b""), Step::Put("b", two)], itself[1]]),
    ];
    for (what, versions) in others {
        save(&neighbour, &make(versions).bytes);
        let a = good(open_with(&path, ""), what);
        assert_eq!(
            (a.info().versions.len(), a.info().files),
            (2, 2),
            "{what}: it is still the list of its own archive"
        );
        let e = fails(a.extract_all(&s.fresh()), Errc::Unsupported, what);
        assert!(e.detail.contains("\"x_1.zpaq\" doesn't belong to it"), "{what}: {e:?}");
    }
    // Its archive is damaged. What is left of it still belongs to it.
    let mut j = make(&itself);
    let list = j.of(b'i')[1].clone();
    j.bytes[list.end - 30] ^= 1;
    save(&neighbour, &j.bytes);
    let a = good(open_with(&path, ""), "its archive is damaged");
    assert!(a.info().damaged && a.info().files == 2, "{:?}", a.info());
    assert_eq!(files_of(&s, &*a).get("b").map(|x| &x[..]), Some(two), "what can be read comes out");
}
fn files_of(s: &Scratch, a: &dyn Archive) -> Files {
    salvage(s, a).0
}
/// Somebody asks for a certain version. If something is missing that it consists of, a test says so. What is wrong with a later one is of no interest.
#[test]
fn damage_and_a_certain_version() {
    let s = Scratch::new("zpaq-certain");
    let mut j = Journal::default();
    let all = many_versions(&mut j, 4, &mut Content::new("zpaq-certain"));
    let begins: Vec<usize> = j.of(b'c').iter().map(|r| r.start).chain([j.bytes.len()]).collect();
    let path = s.join("a.zpaq");
    // only the last two are left, so what the first ones had is missing in both
    save(&path, &j.bytes[begins[2]..]);
    fails(open_with(&path, "").and_then(|a| a.check()), Errc::Corrupt, "all of them");
    for number in [1, 2] {
        let a = good(open_version(&path, "", number, &never()), "one of them");
        assert!(a.info().damaged, "version {number}");
        fails(a.check(), Errc::Corrupt, &format!("version {number}"));
    }
    // the list of files of the third one is damaged
    let mut bad = j.bytes.clone();
    bad[j.of(b'i')[2].end - 40] ^= 4;
    save(&path, &bad);
    fails(open_with(&path, "").and_then(|a| a.check()), Errc::Corrupt, "all of them");
    for number in 1..5 {
        let a = good(open_version(&path, "", number, &never()), "one of them");
        assert_eq!(a.info().damaged, number > 2, "version {number}");
        let is_good = a.check().is_ok();
        assert_eq!(is_good, number <= 2, "version {number}");
        if is_good {
            version(&s, &path, "", number, &all[number as usize - 1]);
        }
    }
}
/// A part that nobody can open is there, but as good as missing.
#[test]
fn a_part_that_is_locked() {
    let s = Scratch::new("zpaq-part-locked");
    let paths: Vec<PathBuf> = (1..5).map(|n| s.join(format!("a_{n:02}.zpaq"))).collect();
    let versions = save_parts(&paths, "", "four parts");
    let Some(locked) = furl_tests::system::keep_away_from(&paths[2]) else { return };
    for path in &paths[..2] {
        let a = good(open_with(path, ""), "in front of it");
        assert!(a.info().damaged && a.info().flaw.contains("\"a_03.zpaq\" can't be opened"), "{:?}", a.info().flaw);
        assert_eq!(salvage(&s, &*a), (versions[1].clone(), true));
    }
    for path in &paths[2..] {
        let e = open_with(path, "").err().unwrap();
        assert!(e.path == paths[2] && !matches!(e.code, Errc::NotFound | Errc::Corrupt), "{e:?}");
    }
    drop(locked);
    expect(&s, &paths[0], just(&versions[3]), "all of them");

    // The one behind a gap is locked. Nobody can tell whether it belongs to these.
    fs::rename(&paths[2], s.join("elsewhere")).unwrap();
    let locked = furl_tests::system::keep_away_from(&paths[3]);
    for path in &paths[..2] {
        let a = good(open_with(path, ""), "in front of a gap");
        let flaw = &a.info().flaw;
        assert!(flaw.starts_with("\"a_04.zpaq\" can't be opened, so Furl can't tell"), "{flaw:?}");
        assert!(a.info().damaged && a.info().versions.len() == 2 && a.check().is_err());
    }
    drop(locked);
    // the first one is, or the second one: whoever opens a later one hears which it is
    fs::rename(s.join("elsewhere"), &paths[2]).unwrap();
    for password in ["", "x"] {
        let versions = save_parts(&paths, password, "four parts");
        for n in [0, 1] {
            let _locked = furl_tests::system::keep_away_from(&paths[n]);
            for path in &paths[2..] {
                let e = open_with(path, password).err().unwrap();
                let is_named = e.path == paths[n] && !matches!(e.code, Errc::NotFound | Errc::Corrupt);
                // without the first one nobody can tell whether the password is right
                let is_doubt = e.code == Errc::WrongPassword && e.detail.contains("or \"a_01.zpaq\" can't be opened");
                assert!(if n == 0 && !password.is_empty() { is_doubt } else { is_named }, "{password:?}, {n}: {e:?}");
            }
        }
        expect(&s, &paths[3], super::Expected { password, ..just(&versions[3]) }, "all of them");
    }
}
/// What is in the way is not always locked or missing.
#[test]
fn whatever_is_in_the_way() {
    let s = Scratch::new("zpaq-in-the-way");
    let name = |n: usize| s.join(format!("a{n}.zpaq"));
    let flaw = |path: &Path| good(open_with(path, ""), "open").info().flaw.clone();
    // a gap of any size
    let parts: Vec<PathBuf> = (1..=60).map(name).collect();
    save_parts(&parts, "", "sixty parts");
    parts[2..58].iter().for_each(|path| fs::remove_file(path).unwrap());
    assert_eq!(flaw(&name(1)), "\"a3.zpaq\" is missing, so newer versions can't be shown.");
    let e = fails(open_with(name(60), ""), Errc::NotFound, "behind the gap");
    assert_eq!(e.path, name(3));
    // something that is no archive at all, and never was an encrypted one
    parts[58..].iter().for_each(|path| fs::remove_file(path).unwrap());
    save(name(3), "This is a text that somebody has written, and by some mistake it has such a name.");
    assert!(flaw(&name(2)).starts_with("\"a3.zpaq\" isn't a valid archive, so Furl can't tell"));
    for password in ["", "x"] {
        fails(open_with(name(3), password), Errc::NotAnArchive, "a text");
    }
    // the second part alone, with the right password
    let both = [s.join("b_01.zpaq"), s.join("b_02.zpaq")];
    save_parts(&both, "x", "two parts");
    fs::remove_file(&both[0]).unwrap();
    let e = fails(open_with(&both[1], "x"), Errc::WrongPassword, "without the first one");
    assert_eq!(e.to_string(), "The password is not correct, or \"b_01.zpaq\" is missing.");
    // but a year is no number of a part
    fs::rename(&both[1], s.join("b_2026.zpaq")).unwrap();
    let e = fails(open_with(s.join("b_2026.zpaq"), "x"), Errc::WrongPassword, "a year");
    assert_eq!(e.to_string(), "The password is not correct.");
}
/// A part for every day, for years. Linux only lets a program open 1024 files if it does not ask for more.
#[test]
fn more_than_a_thousand_parts() {
    let s = Scratch::new("zpaq-many-days");
    let paths: Vec<PathBuf> = (1..=1100).map(|n| s.join(format!("a_{n:04}.zpaq"))).collect();
    let versions = save_parts(&paths, "", "every day");
    let a = good(open_with(&paths[700], ""), "open");
    assert_eq!((a.info().versions.len(), &a.info().flaw[..]), (1100, ""));
    assert_eq!(salvage(&s, &*a), (versions[1099].clone(), false));
}
/// The beginning of a later part is damaged. The rest of it still belongs to the archive.
#[test]
fn a_part_with_a_damaged_beginning() {
    let s = Scratch::new("zpaq-part-damaged");
    let paths: Vec<PathBuf> = (1..5).map(|n| s.join(format!("a_{n:02}.zpaq"))).collect();
    for password in ["", "x"] {
        let versions = save_parts(&paths, password, "four parts");
        let mut bytes = load(&paths[2]);
        bytes[..60].iter_mut().for_each(|b| *b ^= 0x55);
        save(&paths[2], &bytes);
        for path in &paths {
            let a = good(open_with(path, password), "open");
            assert!(a.info().damaged && a.info().versions.len() == 4, "{password:?}: {:?}", a.info());
            assert_eq!(salvage(&s, &*a), (versions[3].clone(), true));
        }
    }
}

/// The same contents can be cut into other pieces. That is no change, and a file that has moved has moved.
#[test]
fn the_same_contents_in_other_pieces() {
    let s = Scratch::new("zpaq-pieces");
    let mut c = Content::new("zpaq-pieces");
    let path = s.join("a.zpaq");
    let (short, long) = (c.make(Kind::Text, 71), c.make(Kind::Random, 3_000_000));
    // the same size, and nearly the same
    let mut other = long.clone();
    *other.last_mut().unwrap() ^= 1;
    let mut middle = long.clone();
    middle[1_000_000] ^= 1;
    let mut j = Journal { block: 400_000, ..Default::default() };
    j.piece = 32;
    j.version(&[Step::Put("short", &short), Step::Put("moves", &short[1..]), Step::Put("empty", b"")]);
    j.piece = 50_000;
    let first = [("long", &long), ("goes", &long), ("end", &long), ("middle", &long), ("two", &middle)];
    j.version(&first.map(|(name, data)| Step::Put(name, data)));
    // the pieces that are there already would only be found again if they were cut in the same way
    j.piece = 16;
    j.version(&[
        Step::Put("short", &short),
        Step::Delete("moves"),
        Step::Put("moved", &short[1..]),
        Step::PutWith("empty", b"", 20_260_102_000_000, b""),
    ]);
    j.piece = 70_000;
    j.version(&[
        Step::Put("long", &long),
        Step::Delete("goes"),
        Step::Put("has gone", &long),
        Step::Put("end", &other),
        Step::Put("middle", &middle),
        Step::Put("two", &long),
    ]);
    // cut at 70,000 and at 50,000, with 350,000 bytes between two places that both have
    j.piece = 50_000;
    j.version(&[Step::Put("middle", &long)]);
    save(&path, &j.bytes);
    let changes = |first: u32, second: u32| -> Vec<(Change, String, String)> {
        let [a, b] = [first, second].map(|n| good(open_version(&path, "", n, &never()), "open"));
        let all = good(differences(&*a, &*b, &never()), "differences");
        let name = |a: &dyn Archive, i: Option<u32>| i.map_or(String::new(), |i| a.entries()[i as usize].path.clone());
        all.iter().map(|d| (d.change, name(&*a, d.before), name(&*b, d.after))).collect()
    };
    let is = |all: &[(Change, &str, &str)]| -> Vec<(Change, String, String)> {
        all.iter().map(|(c, a, b)| (*c, a.to_string(), b.to_string())).collect()
    };
    assert_eq!(changes(2, 3), is(&[(Change::Moved, "moves", "moved")]));
    let wanted = [
        (Change::Changed, "end", "end"),
        (Change::Moved, "goes", "has gone"),
        (Change::Changed, "middle", "middle"),
        (Change::Changed, "two", "two"),
    ];
    assert_eq!(changes(3, 4), is(&wanted));
    assert_eq!(changes(4, 5), is(&[(Change::Changed, "middle", "middle")]));
    assert_eq!(changes(3, 5), is(&[wanted[0], wanted[1], wanted[3]]), "back to what it was");
    assert!(changes(4, 4).is_empty() && changes(5, 3).len() == 3);

    // Where nobody can read them they count as different, and nothing else suffers.
    let place = j.of(b'd')[1].clone();
    let mut bytes = j.bytes.clone();
    bytes[place.start + 200_000] ^= 1;
    save(&path, &bytes);
    let changed = changes(3, 4);
    assert!(changed.iter().any(|x| x.0 == Change::Changed && x.1 == "long"), "{changed:?}");
    assert_eq!(changes(2, 3), is(&[(Change::Moved, "moves", "moved")]));
    // and whoever cancels does not wait
    let [a, b] = [3, 4].map(|n| good(open_version(&path, "", n, &never()), "open"));
    let stop = never();
    stop.stop();
    fails(differences(&*a, &*b, &stop), Errc::Cancelled, "cancelled");
}

/// zpaq can keep a list of what is in an archive that lies somewhere else.
#[test]
fn lists_without_contents() {
    let s = Scratch::new("zpaq-index");
    let mut c = Content::new("zpaq-index");
    let mut j = Journal::default();
    let all = many_versions(&mut j, 2, &mut c);
    let path = s.join("x_0.zpaq");
    save(&path, index_of(&j));
    let a = good(open_with(&path, ""), "open");
    assert_eq!((a.info().versions.len(), a.info().files as usize, a.info().damaged), (2, all[1].len(), false));
    let e = fails(a.extract_all(&s.fresh()), Errc::Unsupported, "extract");
    assert!(e.detail.contains("index"), "{e}");
    // next to its archive it is as good as that
    save(s.join("x_1.zpaq"), &j.bytes);
    expect(&s, &path, just(&all[1]), "with its archive");
    // the archive has lost its last part, which the index still knows
    let second = j.of(b'c')[1].start;
    save(s.join("x_1.zpaq"), &j.bytes[..second]);
    let a = good(open_with(&path, ""), "without the last part");
    assert!(a.info().damaged && a.info().flaw.contains("\"x_2.zpaq\" is missing"), "{:?}", a.info().flaw);
    drop(a);
    save(s.join("x_2.zpaq"), &j.bytes[second..]);
    expect(&s, &path, just(&all[1]), "in two parts");
    fs::remove_file(s.join("x_2.zpaq")).unwrap();
    // something else that is only called like that, also with another number of zeros
    save_parts(&[s.join("x_1.zpaq")], "", "another archive");
    fs::copy(&path, s.join("x_00.zpaq")).unwrap();
    for (path, why) in
        [(&path, "and \"x_1.zpaq\" doesn't belong to it"), (&s.join("x_00.zpaq"), "open the archive itself")]
    {
        let a = good(open_with(path, ""), "with another archive");
        assert_eq!((a.info().versions.len(), a.info().files as usize), (2, all[1].len()));
        let e = fails(a.extract_all(&s.fresh()), Errc::Unsupported, "it is only an index");
        assert!(e.detail.contains(why), "{e:?}");
    }
    save(s.join("x_1.zpaq"), &j.bytes);
    let Some(_locked) = furl_tests::system::keep_away_from(&s.join("x_1.zpaq")) else { return };
    let e = fails(good(open_with(&path, ""), "open").extract_all(&s.fresh()), Errc::Unsupported, "a locked archive");
    assert!(e.detail.contains("and \"x_1.zpaq\" can't be opened"), "{e:?}");
}

/// Programs come from the archive. They can do what they want, but nothing gets out of hand.
#[test]
fn programs_that_misbehave() {
    let s = Scratch::new("zpaq-programs-by-hand");
    let path = s.join("a.zpaq");
    let same = |d: &[u8]| d.to_vec();
    let with = |text: &str| How {
        plan: Plan { after_h: 3, after_m: 5, ..Default::default() },
        program: Some((program(text), same)),
        ..Default::default()
    };
    let data = b"some data";
    for (what, code) in [
        ("an error", "error"),
        ("nothing at all", ""),
        ("no end", "a++ out"),
        ("a jump in front of the beginning", "jmp -9"),
        ("a jump behind the end", "jmp 100"),
        ("a long jump behind the end", "lj 5000"),
    ] {
        save(&path, block("a", "9", data, &with(code)));
        let a = good(open_with(&path, ""), what);
        fails(a.check(), Errc::Corrupt, what);
        assert_eq!(salvage(&s, &*a), (Files::new(), true), "{what}");
    }
    // every address is somewhere, and what divides by zero gets a zero
    let wild = "b=a c=a d=a *b=a *c=a *d=a b-- *b=9 a*=a a*=a b=a a=*b a+=*d a<<=c d=a a%=*d a/=0 a+=1 c<>a *c-- halt";
    save(&path, block("a", "0", data, &How { no_sum: true, ..with(wild) }));
    good(good(open_with(&path, ""), "wild").check(), "wild");
    // these never end, so somebody has to say that it is enough
    for (what, how, comment) in [
        ("a loop", with("a++ jmp -3"), "9"),
        ("a loop that puts out", with("out jmp -3"), "99999999999"),
        (
            "a loop in a model",
            How { plan: Plan { finder: program("jmp -2"), ..some_model() }, ..Default::default() },
            "9",
        ),
    ] {
        let bytes = if how.plan.parts.is_empty() {
            block("a", comment, data, &How { no_sum: true, ..how })
        } else {
            // whoever packs would never come back either
            let harmless = Plan { finder: program("halt"), ..some_model() };
            let good = block("a", comment, data, &How { plan: harmless, ..Default::default() });
            let at = good.windows(2).position(|w| w == [56, 0]).unwrap();
            // "halt" and what stands for its end become a jump to itself
            let mut bytes = [&good[..at], &[63, 254, 0], &good[at + 2..]].concat();
            bytes[18] += 1; // the head is longer by one
            bytes
        };
        save(&path, &bytes);
        let a = good(open_with(&path, ""), what);
        let (stop, is_over) = (never(), AtomicBool::new(false));
        let waited = std::thread::scope(|scope| {
            scope.spawn(|| {
                std::thread::sleep(Duration::from_millis(100));
                assert!(!is_over.load(Ordering::Relaxed), "{what}: it has an end");
                let when = Instant::now();
                stop.stop();
                while !is_over.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                // some milliseconds, but the PC can be busy
                assert!(when.elapsed() < Duration::from_secs(5), "{what}: {:?}", when.elapsed());
            });
            let e = fails(a.test(NO_PROGRESS, &stop), Errc::Cancelled, what);
            is_over.store(true, Ordering::Relaxed);
            e
        });
        drop(waited);
    }
}

/// Whoever cancels does not wait for the end of a block, and whoever has paused goes on where he was.
#[test]
fn cancelling_and_pausing_blocks() {
    let s = Scratch::new("zpaq-cancelling");
    let mut c = Content::new("zpaq-cancelling");
    let all: Vec<(String, Vec<u8>)> = (0..6).map(|i| (format!("{i}"), c.make(Kind::Text, 25_000))).collect();
    let want = files(all.iter().cloned());
    let steps: Vec<Step> = all.iter().map(|(name, data)| Step::Put(name, data)).collect();
    let data = How { plan: some_model(), ..Default::default() };
    let mut j = Journal { data, block: 15_000, ..Default::default() };
    j.version(&steps);
    let (path, older) = (s.join("a.zpaq"), s.join("older.zpaq"));
    save(&path, &j.bytes);
    let parts: Vec<(&str, &str, &[u8])> = all.iter().map(|(name, data)| (&name[..], "", &data[..])).collect();
    save(&older, segments(&parts, &How { plan: some_model(), ..Default::default() }));
    for path in [&path, &older] {
        let mut cancelled = 0;
        for after in [0, 1, 3] {
            let (stop, n) = (never(), AtomicUsize::new(0));
            let watch = |_: &Progress| {
                if n.fetch_add(1, Ordering::Relaxed) >= after {
                    stop.stop();
                }
            };
            let a = good(open_with(path, ""), "open");
            let to = s.fresh();
            // one after the other, so that it takes long enough
            let r = a.extract(&[], &to, &ExtractOptions { threads: 1, ..Default::default() }, Some(&watch), &stop);
            cancelled += u32::from(r.is_err_and(|e| e.code == Errc::Cancelled));
            assert!(
                files_in(&to).iter().all(|(name, data)| want[name] == *data),
                "half a file, cancelled after {after}"
            );
        }
        assert!(cancelled != 0);
        let opened = good(with_pauses(|stop| open(path, "", stop)).0, "open with pauses");
        let to = s.fresh();
        good(with_pauses(|stop| opened.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, stop)).0, "extract");
        same_files(&files_in(&to), &want, "with pauses");
        good(with_pauses(|stop| opened.test(NO_PROGRESS, stop)).0, "test");
        // somebody who has cancelled before it begins
        let stop = never();
        stop.stop();
        fails(open(path, "", &stop), Errc::Cancelled, "open");
    }
}

/// A block can take minutes. Whoever waits for one sees that something happens.
#[test]
fn progress_in_a_block() {
    let s = Scratch::new("zpaq-progress");
    let data = Content::new("zpaq-progress").make(Kind::Random, 400_000);
    let mut j =
        Journal { data: How { plan: some_model(), ..Default::default() }, block: 500_000, ..Default::default() };
    j.version(&[Step::Put("a", &data)]);
    save(s.join("a.zpaq"), &j.bytes);
    let a = good(open_with(s.join("a.zpaq"), ""), "open");
    let seen = std::sync::Mutex::new(Vec::new());
    let watch = |p: &Progress| seen.lock().unwrap().push(p.bytes_done);
    good(a.test(Some(&watch), &never()), "test");
    let mut seen = seen.into_inner().unwrap();
    assert!(seen.is_sorted() && seen.last() == Some(&(data.len() as u64)), "{seen:?}");
    seen.dedup();
    assert!(seen.len() > 3, "{seen:?}");
}

/// Models and programs say how much memory they want, which can be more than any PC has.
#[test]
fn too_much_memory() {
    use furl_engine::codec::zpaq::Kind as Part;
    let s = Scratch::new("zpaq-memory");
    let path = s.join("a.zpaq");
    let small = block("a", "4", b"good", &How::default());
    const PARTS: usize = 90;
    let parts = (0..PARTS).map(|_| Part::Direct { bits: 4, limit: 1 }).collect();
    let mut large = block("b", "1", b"x", &How { plan: Plan { parts, ..Default::default() }, ..Default::default() });
    // tables of 2^32 numbers, together more than a terabyte
    let at = large.windows(3).position(|w| w == [2, 4, 1]).unwrap();
    (0..PARTS).for_each(|i| large[at + 3 * i + 1] = 32);
    save(&path, [&small[..], &large].concat());
    let a = good(open_with(&path, ""), "open");
    let to = s.fresh();
    let r = good(a.extract_all(&to), "extract");
    same_files(&files_in(&to), &files([("a", "good")]), "the other one");
    let why = &r.skipped[0].reason;
    assert!(why.code == Errc::Unsupported && why.detail.contains(" GB of memory"), "{why:?}");
    // If a block does not say how much comes out, it has to be unpacked for the list. That must not keep anybody from the others.
    let size = large.windows(4).position(|w| w == b"b\x001\0").unwrap() + 2;
    large.remove(size);
    save(&path, [&small[..], &large].concat());
    let a = good(open_with(&path, ""), "open without a size");
    let to = s.fresh();
    let r = good(a.extract_all(&to), "extract without a size");
    same_files(&files_in(&to), &files([("a", "good")]), "the other one, without a size");
    assert!(r.skipped.len() == 1 && r.skipped[0].reason.detail.contains(" GB of memory"), "{r:?}");
}

/// ZPAQ archives without compression have files in them as they are, and these can be archives themselves.
#[test]
fn an_archive_at_the_end() {
    let s = Scratch::new("zpaq-inner");
    let mut j = Journal::default();
    let zip = handmade::zip(&[handmade::member("inner.txt", "inner")]);
    j.version(&[Step::Put("a.txt", b"text"), Step::Put("in.zip", &zip)]);
    let want = files([("a.txt", &b"text"[..]), ("in.zip", &zip)]);
    save(s.join("a.zpaq"), &j.bytes);
    expect(&s, &s.join("a.zpaq"), just(&want), "with a ZIP file in it");
    // the older kind ends with the file itself, but for a few bytes
    save(s.join("b.zpaq"), block("in.zip", &zip.len().to_string(), &zip, &How { no_sum: true, ..Default::default() }));
    expect(&s, &s.join("b.zpaq"), just(&files([("in.zip", &zip)])), "at its end");
    // whatever it is called
    save(s.join("c.dat"), &j.bytes);
    expect(&s, &s.join("c.dat"), just(&want), "with another name");
}

/// Every sector of the disk in turn cannot be read. What comes out is right, and it is as much as if somebody had written something else there.
#[test]
fn sectors_that_cannot_be_read() {
    const SECTOR: usize = 4096;
    let s = Scratch::new("zpaq-sectors");
    let mut c = Content::new("zpaq-sectors");
    let mut j = Journal { block: 12_000, ..Default::default() };
    let mut all = many_versions(&mut j, 3, &mut c);
    // where a sector is refused Furl has such bytes, so here they are right by chance, and so is the file
    let same = [0xff; 20_000];
    j.version(&[Step::Put("same", &same)]);
    let mut last = all[all.len() - 1].clone();
    last.insert("same".into(), same.to_vec());
    all.push(last);
    let (original, blocks) = (j.bytes, j.blocks);
    side_by_side(original.len().div_ceil(SECTOR), |n| {
        let path = s.fresh().join("a.zpaq");
        let place = n * SECTOR..((n + 1) * SECTOR).min(original.len());
        let what = format!("sector {n}");
        let mut other = original.clone();
        other[place.clone()].iter_mut().for_each(|b| *b ^= 0x5a);
        let mut found = Vec::new();
        for bytes in [&other, &original] {
            save(&path, bytes);
            let is_refused = bytes == &original;
            if is_refused {
                let refused = place.start as u64..place.end as u64;
                let disk =
                    BadDisk { file: path.clone(), places: vec![refused], code: BAD_SECTOR, ..Default::default() };
                pretend_bad(disk);
            }
            let there = match open_with(&path, "") {
                Ok(a) => {
                    let (there, complaint) = salvage(&s, &*a);
                    let hit = blocks.iter().enumerate().filter(|(_, b)| b.1.start < place.end && place.start < b.1.end);
                    let hit: Vec<(usize, char)> = hit.map(|(i, b)| (i, b.0.into())).collect();
                    let (files, versions) = (all[all.len() - 1].len(), a.info().versions.len());
                    let about = format!(
                        "refused: {is_refused}, blocks {hit:?}, {} of {files} files, {versions} versions",
                        there.len()
                    );
                    let is_right = is_refused && original[place.clone()].iter().all(|b| *b == 0xff);
                    if is_right {
                        // but that the disk fails is said all the same
                        assert!(!complaint && a.check().is_ok_and(|r| r.disk_fails), "{what}, {about}");
                        assert!(Some(&there) == all.last(), "{what}");
                        continue;
                    }
                    assert!(complaint || n != 0 && a.check().is_err(), "{what}: nobody hears of it, {about}");
                    assert!(!a.check().is_ok_and(|r| r.disk_fails), "{what}");
                    there
                }
                Err(e) => {
                    assert!(n == 0, "{what}: {e}");
                    Files::new()
                }
            };
            for (name, data) in &there {
                assert!(all.iter().any(|v| v.get(name) == Some(data)), "{what}: {name} is wrong");
            }
            found.push(there);
        }
        repair(&path);
        let all_the_same = found.windows(2).all(|x| x[0] == x[1]);
        assert!(all_the_same, "{what}: {:?}", found.iter().map(|x| x.keys().collect::<Vec<_>>()).collect::<Vec<_>>());
    });
}

/// What is packed in a block says how long it is. If that is damaged, it can lead past everything behind it, up to the end of the archive. What comes later is found all the same.
#[test]
fn lengths_that_lead_too_far() {
    let s = Scratch::new("zpaq-far");
    let mut j = Journal { block: 3000, piece: 1000, ..Default::default() };
    let data = |v: usize| text(50 * v, 300);
    let names = ["one", "two", "three", "four"];
    for (v, name) in names.iter().enumerate() {
        j.version(&[Step::Put(name, &data(v))]);
    }
    let of_version = |i: usize| j.blocks[..=i].iter().filter(|x| x.0 == b'c').count() - 1;
    for (i, (kind, range)) in j.blocks.iter().enumerate() {
        // behind the comment, which ends with this mark
        let at = range.start + 6 + j.bytes[range.clone()].windows(4).position(|x| x == MARK.as_bytes()).unwrap();
        for length in [u32::MAX, 50_000, 3] {
            let mut bytes = j.bytes.clone();
            bytes[at..at + 4].copy_from_slice(&length.to_be_bytes());
            let (path, what) = (s.fresh().join("a.zpaq"), format!("block {i} ({}), {length}", char::from(*kind)));
            save(&path, &bytes);
            let a = good(open_with(&path, ""), &what);
            let (there, complaint) = salvage(&s, &*a);
            assert!(complaint || a.check().is_err(), "{what}: nobody hears of it");
            for (v, name) in names.iter().enumerate() {
                let found = there.get(*name);
                assert!(found.is_none_or(|x| *x == data(v)), "{what}: {name} is wrong");
                // the lists of pieces can be made again from the data
                let is_hit = v == of_version(i) && *kind != b'h' && *kind != b'c';
                assert!(found.is_some() || is_hit, "{what}: {name} is gone");
            }
        }
    }
    // the other kind, where files just stand one behind the other
    let all: Vec<Vec<u8>> = (0..4).map(|v| block(names[v], "15000", &data(v), &How::default())).collect();
    let bytes = all.concat();
    let at = bytes.windows(8).position(|x| x == b"15000\0\0\0").unwrap();
    for length in [u32::MAX, 30_000] {
        let mut bytes = bytes.clone();
        bytes[at + 8..at + 12].copy_from_slice(&length.to_be_bytes());
        save(s.join("b.zpaq"), &bytes);
        let (there, complaint) = salvage(&s, &*good(open_with(s.join("b.zpaq"), ""), "without versions"));
        assert!(complaint && (1..4).all(|v| there.get(names[v]) == Some(&data(v))), "{length}: {:?}", there.keys());
    }
}
/// Somebody makes an archive of beginnings, each of which says that all the rest belongs to it. Nobody reads that again and again.
#[test]
fn beginnings_without_an_end() {
    struct Counted<'a> {
        all: &'a [u8],
        at: usize,
        read: &'a AtomicUsize,
    }
    impl Source for Counted<'_> {
        fn next(&mut self, piece: &mut Vec<u8>) -> furl_engine::base::Res {
            let n = (self.all.len() - self.at).min(4096);
            piece.clear();
            piece.extend_from_slice(&self.all[self.at..self.at + n]);
            self.at += n;
            self.read.fetch_add(n, Ordering::Relaxed);
            Ok(())
        }
        fn pass(&mut self, bytes: u64) -> furl_engine::base::Res {
            self.at = self.all.len().min(self.at.saturating_add(bytes as usize));
            Ok(())
        }
        fn go_to(&mut self, at: u64) -> furl_engine::base::Res<bool> {
            self.at = at as usize;
            Ok(true)
        }
    }
    let one = block("a", "9", &[7; 300], &How::default());
    // only its end is missing, so each leads into the next one
    let all = one[..one.len() - 200].repeat(5000);
    let read = AtomicUsize::new(0);
    let mut r = Reader::new(Counted { all: &all, at: 0, read: &read });
    let mut count = 0;
    while !matches!(r.block(), Ok(false)) {
        count += 1;
        while r.segment().and_then(|x| r.unpack(&mut |_| Ok(())).map(|()| x)).is_ok_and(|x| x.is_some()) {}
    }
    let read = read.load(Ordering::Relaxed) >> 20;
    assert!(count > 20 && read < 40, "{count} blocks, {read} MB of {} KB", all.len() >> 10);
}

/// Without checksums nobody but the disk knows that something is wrong.
#[test]
fn sectors_without_checksums() {
    let s = Scratch::new("zpaq-no-sums");
    let mut c = Content::new("zpaq-no-sums");
    let all = [("a", c.any(3000)), ("b", c.any(9000)), ("c", c.any(700)), ("d", c.any(5000))];
    let how = || How { no_sum: true, ..Default::default() };
    let sizes = all.each_ref().map(|x| x.1.len().to_string());
    let part = |n: usize| (all[n].0, &sizes[n][..], &all[n].1[..]);
    // the last two are blocks of their own
    let blocks = [segments(&[part(0), part(1)], &how()), segments(&[part(2)], &how()), segments(&[part(3)], &how())];
    let path = s.join("a.zpaq");
    save(&path, blocks.concat());
    expect(&s, &path, of(&files(all.clone()), Format::Other), "without checksums");
    // in the second file, which is the end of the first block
    let place = 7000..7512;
    pretend_bad(BadDisk { file: path.clone(), places: vec![place], code: BAD_SECTOR, ..Default::default() });
    let a = good(open_with(&path, ""), "open");
    assert!(!a.info().has_checksums);
    let (there, complaint) = salvage(&s, &*a);
    assert!(complaint && a.check().is_err() && a.whole(1).is_err(), "nobody hears of it");
    assert_eq!(there.keys().collect::<Vec<_>>(), ["a", "c", "d"]);
    assert!(all.iter().all(|(name, data)| there.get(*name).is_none_or(|x| x == data)));
    drop(a);
    repair(&path);

    // The same for a list of files. The place lies in the middle of a name, and with other letters it would be a name as well.
    let long = (0..70).map(|i| format!("{i:0200}")).collect::<Vec<_>>().join("/");
    let mut j = Journal { lists: how(), ..Default::default() };
    j.version(&[Step::Put("x", &all[1].1)]);
    j.version(&[Step::Put(&long, &all[1].1[1..])]);
    let place = j.of(b'i')[1].clone();
    save(&path, &j.bytes);
    good(open_with(&path, "").and_then(|a| a.check()), "a good disk");
    let refused = place.start as u64 + 7000..place.start as u64 + 7100;
    pretend_bad(BadDisk { file: path.clone(), places: vec![refused], code: BAD_SECTOR, ..Default::default() });
    let a = good(open_with(&path, ""), "open");
    let names: Vec<&str> = a.entries().iter().map(|e| &e.path[..]).collect();
    assert!(names == ["x"] && a.check().is_err(), "{names:?}");
    repair(&path);
}

/// What Furl cannot do with these archives is said in words, and the archive stays as it is.
#[test]
fn what_is_not_possible() {
    let s = Scratch::new("zpaq-not-possible");
    let path = s.join("a.zpaq");
    fs::copy(others("versions.zpaq"), &path).unwrap();
    let (before, one) = (load(&path), s.join("one"));
    save(&one, "1");
    let says = |r: Result<Stats>, text: &str| {
        let e = r.err().unwrap_or_else(|| panic!("{text}: succeeded"));
        assert!(e.detail.contains(text), "{e:?}");
        assert_eq!(load(&path), before, "{text}");
    };
    let o = CreateOptions::default();
    let new = [input(&one, "one")];
    says(forget(&path, &[1], &o, NO_PROGRESS, &never()), "only delete versions from .furl archives");
    says(snapshot(&path, &new, &o, NO_PROGRESS, &never()), "only save versions in .furl archives");
    says(change(&path, &UpdateRequest { add: new.to_vec(), ..Default::default() }, &o), "ZPAQ archive is read-only");
    says(create(&s.join("new.zpaq"), &new, &o, NO_PROGRESS, &never()), "can't create it");
    // the one that zpaqfranz adds
    for sign in ["FRANZEN\x1a", "FRENZEN\x1a"] {
        let path = s.join("a.zpaq.franzen");
        save(&path, [sign.as_bytes(), &Content::new("franzen").make(Kind::Random, 3000)].concat());
        let e = open_with(&path, "secret").err().unwrap();
        assert!(e.code == Errc::Unsupported && e.detail.contains("-franzen"), "{e:?}");
    }
}

/// Whatever is done in place of a program, the program does the same: also with input that nobody would give it.
#[test]
fn shortcuts_do_what_programs_do() {
    let bytes = load(others("programs.zpaq"));
    let franz = load(others("zpaqfranz.zpaq"));
    let mut rng = Rng::new("zpaq-shortcuts");
    let mut kinds = std::collections::BTreeSet::new();
    let mut compared = 0;
    for all in [&bytes, &franz] {
        for (program, h, m, input) in programs_in(all) {
            let Some(known) = Known::of(&program, h, m) else { continue };
            let is_new = kinds.insert(format!("{known:?}"));
            if !is_new && matches!(known, Known::Bits { .. }) {
                continue;
            }
            for turn in 0..or_long(60, 600) {
                let mut input = input.clone();
                // a memory that is too small as well
                let m = if turn % 3 == 0 && m > 8 { 8 } else { m.min(20) };
                let h = if matches!(known, Known::Sort { .. }) { m } else { h };
                for _ in 0..turn % 4 {
                    let at = rng.below(input.len());
                    match rng.below(4) {
                        0 => input[at] = rng.number() as u8,
                        1 => input[at] ^= 1 << rng.below(8),
                        2 => input.truncate(at + 1),
                        _ => {
                            let some = input[at..].to_vec();
                            input.extend(some);
                        }
                    }
                }
                let mut short = Vec::new();
                let expected = [None, Some(0), Some(1500), Some(u64::MAX)][turn % 4];
                let done = known.undo(&mut input.clone(), m, expected, &mut |data| {
                    short.extend_from_slice(data);
                    Ok(())
                });
                let what = format!("{known:?}, turn {turn}");
                match done {
                    Ok(true) => {}
                    Ok(false) => {
                        assert!(short.is_empty(), "{what}: something has been put out already");
                        continue;
                    }
                    Err(_) => continue, // it would never end
                }
                let mut machine = Machine::new(&program, h, m).unwrap();
                let mut long = Vec::new();
                let mut sink = |data: &[u8]| {
                    long.extend_from_slice(data);
                    Ok(())
                };
                let mut run = || -> furl_engine::base::Res {
                    input.iter().try_for_each(|&b| machine.make(b.into(), &mut sink))?;
                    machine.make(u32::MAX, &mut sink)?;
                    machine.flush(&mut sink)
                };
                let done = run();
                assert!(done.is_ok() && long == short, "{what}: {} and {} bytes", long.len(), short.len());
                compared += 1;
            }
        }
    }
    assert!(kinds.len() == 24 && compared > 700, "{compared} times, {kinds:?}");
}
