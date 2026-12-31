//! The command line tool as a real program: its exit codes, what it writes where, and what only shows in a program with a
//! manifest of its own.
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

use furl_engine::archive::other::crc32;
use furl_engine::base::processor::NO_AVX2;
use furl_engine::{DAMAGED_OR_LOCKED, END_IS_MISSING, MORE_BEHIND, NOTHING_RECOVERED, OLDER_ONES_STAY, PART_RECOVERED};
use furl_tests::handmade::{Member, Zip, entry, gzip, member, tar, zip};
use furl_tests::{
    Content, Kind, Scratch, a_folder, files_in, in_old_letters, load, make, remove_all, same_files, save,
    zip_with_two_passwords,
};

/// The one that cargo has built, or another one that is to do the same: `python tools/no_avx2.py test` has the build for processors without AVX2 do all this.
/// Every test takes the program from here: on Linux it lies elsewhere than where it was built, and `tools/no_avx2.py test` has another one do all of this.
fn the_program() -> PathBuf {
    std::env::var_os("FURL_PROGRAM").map_or_else(|| env!("CARGO_BIN_EXE_furl").into(), PathBuf::from)
}

/// With the build for processors without AVX2 that lies beside it, if there is one.
fn copy_program(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap();
    if let other = from.with_file_name(NO_AVX2)
        && other.exists()
    {
        std::fs::copy(other, to.with_file_name(NO_AVX2)).unwrap();
    }
}

/// Exit code, output, complaints.
fn furl(folder: &Path, args: &[impl AsRef<OsStr>]) -> (i32, String, String) {
    let mut program = Command::new(the_program());
    let done = program.args(args).current_dir(folder).output().unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).expect("what goes to a file is UTF-8");
    (done.status.code().unwrap(), text(done.stdout), text(done.stderr))
}

/// Writes down in the file `FURL_MARK` that it has been started, if it has the name of another program. That comes before anything else that a
/// test program does, whatever it is told. So copies of this one can stand for programs that nobody may start.
extern "C" fn say_that_it_runs() {
    let Some(mark) = std::env::var_os("FURL_MARK") else { return };
    let own = std::env::current_exe().unwrap_or_default();
    let name = own.file_stem().unwrap_or_default();
    if !name.to_string_lossy().starts_with("cli") {
        _ = std::fs::write(mark, name.as_encoded_bytes());
        std::process::exit(0);
    }
}
#[used]
#[cfg_attr(windows, unsafe(link_section = ".CRT$XCU"))]
#[cfg_attr(target_os = "linux", unsafe(link_section = ".init_array"))]
static FIRST: extern "C" fn() = say_that_it_runs;

/// libarchive can be told to start programs for what it cannot do itself, and does so without being told if it was built without a filter: any program
/// of that name, from the current folder as well. Whoever opens a file that came with such a program must not start it.
#[test]
fn no_other_program_is_started() {
    let s = Scratch::new("cli-others");
    let (work, own, path) = (s.join("work"), s.join("own"), s.join("path"));
    let ending = std::env::consts::EXE_SUFFIX;
    let names = "lz4 lzop lrzip grzip zstd zstdcat unzstd pzstd xz unxz xzdec lzma unlzma lzip plzip lunzip bzip2 bunzip2 pbzip2 gzip gunzip zcat pigz compress \
                 uncompress uudecode 7z 7za 7zr 7zz tar bsdtar zip unzip rar unrar cabextract cpio rpm2cpio sh cmd";
    let this = std::env::current_exe().unwrap();
    for folder in [&work, &own, &path] {
        std::fs::create_dir_all(folder).unwrap();
        for name in names.split_whitespace() {
            let to = folder.join(format!("{name}{ending}"));
            std::fs::hard_link(&this, &to).or_else(|_| std::fs::copy(&this, &to).map(|_| ())).unwrap();
        }
    }
    let usual = std::env::var_os("PATH").unwrap_or_default();
    let furl = own.join(format!("furl{ending}"));
    copy_program(&the_program(), &furl);
    // libraries that lie beside it are its own, but not those of the folder somebody is in
    for name in ["7z.dll", "archiveint.dll", "7z.so", "libarchive.so.13", "FurlNoAVX2.dll", "furl-no-avx2"] {
        std::fs::hard_link(&this, work.join(name))
            .or_else(|_| std::fs::copy(&this, work.join(name)).map(|_| ()))
            .unwrap();
    }
    let all = [&path].into_iter().cloned().chain(std::env::split_paths(&usual));
    let all = std::env::join_paths(all).unwrap();
    // what has been started by it
    let started_by = |program: &Path, args: &[&str], mark: &str| {
        let mark = s.join(mark);
        let mut c = Command::new(program);
        c.args(args).current_dir(&work).env("PATH", &all).env("FURL_MARK", &mark).stdin(std::process::Stdio::null());
        c.output().unwrap();
        std::fs::read(&mark).ok().map(|name| String::from_utf8(name).unwrap())
    };
    // they would tell
    for (i, folder) in [&work, &own, &path].into_iter().enumerate() {
        let said = started_by(&folder.join(format!("lz4{ending}")), &["-d", "-q"], &format!("known {i}"));
        assert_eq!(said.as_deref(), Some("lz4"), "a program that is started does not say so");
    }

    let text = b"hello, hello, hello";
    let begins: [(&str, &[u8]); 15] = [
        ("lz4", b"\x04\x22\x4d\x18\x60\x40\x82\x05\0\0\x80hello\0\0\0\0"),
        ("old.lz4", b"\x02\x21\x4c\x18\x06\0\0\0\x50hello"),
        ("zst", b"\x28\xb5\x2f\xfd\x20\x05\x29\0\0hello"),
        ("lz", b"LZIP\x01\x0c"),
        ("lzma", b"\x5d\0\0\x80\0\xff\xff\xff\xff\xff\xff\xff\xff\0"),
        ("xz", b"\xfd7zXZ\0\0\x04\xe6\xd6\xb4\x46"),
        ("bz2", b"BZh91AY&SY"),
        ("gz", b"\x1f\x8b\x08\0\0\0\0\0\0\x03"),
        ("Z", b"\x1f\x9d\x90"),
        ("lzo", b"\x89LZO\0\x0d\x0a\x1a\x0a"),
        ("lrz", b"LRZI\0\x06"),
        ("grz", b"GRZipII\0\x02\x04:)"),
        ("uu", b"begin 644 a.txt\n"),
        ("rpm", b"\xed\xab\xee\xdb\x03\0\0\0"),
        ("cab", b"MSCF\0\0\0\0"),
    ];
    save(work.join("in/a.txt"), text);
    let mut names = Vec::new();
    for (kind, begin) in begins {
        for name in [format!("a.txt.{kind}"), format!("a.tar.{kind}")] {
            save(work.join(&name), [begin, &text.repeat(100)].concat());
            names.push(name);
        }
    }
    let new = "furl zip 7z tar tar.gz tar.bz2 tar.xz tar.zst tar.lz4 tar.lz tar.lzma tar.Z rar iso cab cpio";
    names.extend(new.split_whitespace().map(|kind| format!("new.{kind}")));
    std::thread::scope(|scope| {
        for some in names.chunks(names.len().div_ceil(8)) {
            let (furl, started_by) = (&furl, &started_by);
            scope.spawn(move || {
                for name in some {
                    for args in [&["a", name, "in"][..], &["t", name], &["x", name, "-y", "-o", "out"]] {
                        let started = started_by(furl, args, &format!("mark {name}"));
                        assert_eq!(started, None, "furl {args:?} starts a program");
                    }
                }
            });
        }
    });
    assert!(work.join("new.zip").exists() || !furl_tests::with_library(), "nothing has been tried");
}

#[test]
fn everyday_use() {
    let s = Scratch::new("cli");
    save(s.join("in/one.txt"), "one");
    save(s.join("in/deep/zwei Käfer 🐞.txt"), "two");
    save(s.join("more.txt"), "more");
    for name in ["a.furl", "a.zip", "a.7z", "a.tar.gz"] {
        if name == "a.7z" && !furl_tests::with_7zip() {
            continue;
        }
        let run = |args: &[&str]| furl(s.path(), args);
        let (code, _, complaint) = run(&["a", name, "in"]);
        assert_eq!(code, 0, "{name}: create: {complaint}");
        assert_eq!(run(&["a", name, "more.txt", "-q"]), (0, String::new(), String::new()), "{name}: add");
        let (code, list, _) = run(&["l", name]);
        assert_eq!(code, 0, "{name}: list");
        for there in ["in/one.txt", "in/deep/zwei Käfer 🐞.txt", "more.txt", "3 files"] {
            assert!(list.contains(there), "{name} does not list {there}: {list}");
        }
        assert_eq!(run(&["t", name]).0, 0, "{name}: test");
        assert_eq!(run(&["d", name, "in/one.txt"]).0, 0, "{name}: delete");
        assert_eq!(run(&["x", name, "-o", "out", "-y"]).0, 0, "{name}: extract");
        let there = files_in(&s.join("out"));
        let names: Vec<&str> = there.keys().map(|k| &k[..]).collect();
        assert_eq!(names, ["in/deep/zwei Käfer 🐞.txt", "more.txt"], "{name}");
        furl_tests::remove_all(&s.join("out")).unwrap();
    }
}

#[test]
fn exit_codes() {
    let s = Scratch::new("cli-codes");
    let run = |args: &[&str]| furl(s.path(), args);
    let version = run(&["--version"]);
    assert_eq!((version.0, version.2.is_empty()), (0, true));
    assert!(version.1.contains(env!("CARGO_PKG_VERSION")), "{}", version.1);
    let help = run(&["--help"]);
    assert!(help.0 == 0 && help.1.contains("furl x <archive>"));
    let ends = help.1.matches("\r\n").count();
    assert_eq!(ends, if cfg!(windows) { help.1.lines().count() } else { 0 }, "lines end as the system expects it");
    assert!(help.1.lines().all(|line| line.chars().count() <= 120), "{}", help.1);
    assert_eq!(help.1.contains("-sfx"), cfg!(windows), "{}", help.1);
    assert_eq!(run(&["fold", "a.furl"]).0, 2, "a command that does not exist");
    assert_eq!(run(&["a", "a.furl", "--wrong"]).0, 2, "an option that does not exist");
    assert_eq!(run(&["a", "a.furl", "Cargo.toml", "-t", "many"]).0, 2, "a number that is none");
    let (code, out, complaint) = run(&["t", "missing.furl"]);
    assert!(code == 1 && out.is_empty() && complaint.contains("missing.furl"), "{code}, {out}, {complaint}");
    save(s.join("bad.furl"), "this is no archive");
    assert_eq!(run(&["t", "bad.furl"]).0, 1);
    assert_eq!(run(&["a", "a.furl", "missing.txt"]).0, 1);
}

/// A folder does not take the place of a file, nor the other way round, and a name that no disk takes is called what it is.
#[test]
fn a_folder_over_a_file() {
    let s = Scratch::new("cli-over");
    save(s.join("file/x"), "file");
    save(s.join("folder/x/in.txt"), "folder");
    for name in ["a.furl", "v.furl", "a.zip", "a.7z", "a.tar"] {
        if (name == "a.7z" && !furl_tests::with_7zip()) || (name == "a.tar" && !furl_tests::with_library()) {
            continue;
        }
        for order in [["file", "folder"], ["folder", "file"]] {
            let archive = s.join(order[0]).with_extension(name);
            let path = archive.to_str().unwrap();
            for (i, from) in order.into_iter().enumerate() {
                let command = if name == "v.furl" && i == 0 { "s" } else { "a" };
                let (code, _, complaint) = furl(&s.join(from), &[command, path, "x"]);
                assert_eq!(code, 0, "{name}, {order:?}: {complaint}");
            }
            assert_eq!(furl(s.path(), &["t", path]).0, 0, "{name}, {order:?}");
            let to = s.fresh();
            let (code, _, complaint) = furl(s.path(), &["x", path, "-o", to.to_str().unwrap()]);
            assert_eq!(code, 0, "{name}, {order:?}: {complaint}");
            let want = furl_tests::files([("x (2)", "file"), ("x/in.txt", "folder")]);
            furl_tests::same_files(&files_in(&to), &want, &format!("{name}, {order:?}"));
        }
    }
    let long = "l".repeat(300);
    save(s.join("long.zip"), zip(&[member(&long, "1"), member(format!("{long}/a"), "2"), member("good", "3")]));
    let (code, _, complaint) = furl(s.path(), &["x", "long.zip", "-o", "out"]);
    assert!(code == 1 && !complaint.contains("not found"), "{complaint}");
    assert!(complaint.matches("This file name is too long for the file system.").count() >= 2, "{complaint}");
    assert_eq!(files_in(&s.join("out")), furl_tests::files([("good", "3")]));
}

/// Where something may be missing, nobody gets a 0 and no word.
#[test]
fn what_damage_leaves_out() {
    let s = Scratch::new("cli-damage");
    let run = |args: &[&str]| furl(s.path(), args);
    if furl_tests::with_library() {
        let all = tar(&["a.txt", "docs/b.txt", "docs/c.txt"].map(|name| entry(name, name)));
        save(s.join("cut.tar"), &all[..2500]);
        for (args, code) in [
            (&["l", "cut.tar"][..], 1),
            (&["x", "cut.tar", "-o", "1"], 1),
            (&["x", "cut.tar", "docs", "-o", "2"], 1),
            (&["x", "cut.tar", "docs/*", "-o", "3"], 1),
            (&["x", "cut.tar", "a.txt", "-o", "4"], 0), // this one is there for sure
        ] {
            let (got, _, complaint) = run(args);
            assert_eq!((got, complaint.contains("damaged")), (code, code == 1), "{args:?}: {complaint}");
        }
        assert_eq!(files_in(&s.join("3")).len(), 1);
        // packed as a whole: what is complete comes out, and people hear where it is
        let packed = gzip(tar(&["a.txt", "docs/b.txt", "docs/c.txt"].map(|name| entry(name, [7; 9000]))));
        save(s.join("cut.tar.gz"), &packed[..packed.len() * 3 / 4]);
        let (code, _, complaint) = run(&["x", "cut.tar.gz", "-o", "5"]);
        let told = "\"cut.tar.gz\" is damaged.\nfurl: The end of the archive is missing. Download or copy it again.\nfurl: the files that could be recovered are in 5. Some may be missing or damaged\n";
        assert!(code == 1 && complaint.replace('\r', "").ends_with(told), "{complaint}");
        assert_eq!(files_in(&s.join("5")).len(), 2);
        // Half a file that is packed on its own: nobody takes what comes out for all of it.
        save(s.join("log.txt.gz"), &gzip([b'x'; 9000])[..5000]);
        let (code, _, complaint) = run(&["x", "log.txt.gz", "-o", "10"]);
        assert!(code == 1 && complaint.contains(END_IS_MISSING) && complaint.contains(PART_RECOVERED), "{complaint}");
        assert!(files_in(&s.join("10")).keys().eq(["log (incomplete).txt"]));
        // Two archives behind one another: only the first one is listed, and nobody takes that for everything.
        save(s.join("two.tar"), [tar(&[entry("a.txt", "1")]), tar(&[entry("b.txt", "2")])].concat());
        for command in ["l", "t", "i", "x"] {
            let (code, _, complaint) = run(&[command, "two.tar", "-o", "11"]);
            assert!(code == 1 && complaint.contains(MORE_BEHIND), "{command}: {code}, {complaint}");
        }
        assert!(files_in(&s.join("11")).keys().eq(["a.txt"]));
        // One wrong bit in there: whoever names a file hears of it as well, and what is there already stays.
        let mut bad = gzip(tar(&[entry("report.txt", "The price is 1333."), entry("notes.txt", [7; 900])]));
        let at = bad.windows(4).position(|x| x == b"1333").unwrap();
        bad[at] ^= 8;
        save(s.join("bad.tar.gz"), bad);
        for names in [&[][..], &["report.txt"], &["rep*"]] {
            save(s.join("6/report.txt"), "older");
            let (code, _, complaint) = run(&[&["x", "bad.tar.gz", "-o", "6", "-y"][..], names].concat());
            assert!(code == 1 && complaint.contains(OLDER_ONES_STAY), "{names:?}: {complaint}");
            assert_eq!(load(s.join("6/report.txt")), b"older", "{names:?}");
        }
        let (code, _, complaint) = run(&["x", "bad.tar.gz", "report.txt", "-o", "7"]);
        assert!(code == 1 && complaint.contains("recovered are in 7. Some may be missing or damaged"), "{complaint}");
        assert_eq!(load(s.join("7/report.txt")), b"The price is 9333.");
        // It ends in the middle of the only file that somebody wants. Nobody is sent to look for what is not there, and the older one stays.
        for (folder, there) in [("8", None), ("9", Some(&b"older"[..]))] {
            there.into_iter().for_each(|text| save(s.join(folder).join("docs/c.txt"), text));
            let (code, _, complaint) = run(&["x", "cut.tar.gz", "docs/c.txt", "-o", folder, "-y"]);
            assert!(code == 1 && complaint.contains(NOTHING_RECOVERED), "{complaint}");
            assert!(!complaint.contains("recovered are in"), "{complaint}");
            assert_eq!(files_in(&s.join(folder)).get("docs/c.txt").map(|x| &x[..]), there);
        }
    }
    // the newest version is damaged, those before it are not
    save(s.join("in/a.txt"), "one");
    assert_eq!(run(&["s", "v.furl", "in"]).0, 0);
    let first = load(s.join("v.furl")).len();
    save(s.join("in/a.txt"), "two and more");
    assert_eq!(run(&["s", "v.furl", "in"]).0, 0);
    let mut bytes = load(s.join("v.furl"));
    let last = bytes.len() - 1;
    assert!(last > first);
    bytes[last] ^= 1;
    save(s.join("v.furl"), bytes);
    for (args, code) in [
        (&["l", "v.furl"][..], 1),
        (&["x", "v.furl", "-o", "5"], 1),
        (&["x", "v.furl", "in", "-o", "6"], 1),
        (&["x", "v.furl", "-v", "1", "-o", "7"], 0), // whoever asks for it gets what they want
    ] {
        let (got, _, complaint) = run(args);
        assert_eq!((got, complaint.contains("damaged")), (code, code == 1), "{args:?}: {complaint}");
    }
    assert_eq!(load(s.join("5/in/a.txt")), b"one");
}

/// From a damaged archive everything comes out that the damage has not reached. The rest is named, with the reason, and the exit code says that something is missing. What was there before stays.
#[test]
fn what_is_left_of_a_damaged_archive() {
    let (s, mut c) = (Scratch::new("cli-leftover"), Content::new("cli-leftover"));
    let names = ["1 first", "2 lost", "3 its copy", "4 last"];
    let lost = c.make(Kind::Random, 700_000);
    for password in [&[][..], &["-p", "secret"]] {
        let run = |args: &[&str]| furl(s.path(), &[args, password].concat());
        // An encrypted block is good or not, with all that is in there. So the others get one of their own: text is not stored as it is.
        let others = if password.is_empty() { Kind::Random } else { Kind::Text };
        let (first, last) = (c.make(others, 300_000), c.make(others, 200_000));
        let data = [&first, &lost, &lost, &last];
        names.iter().zip(data).for_each(|(name, data)| save(s.join("in").join(name), data));
        let why = if password.is_empty() { "Checksum mismatch." } else { "needed to extract this file is damaged." };
        assert_eq!(run(&["a", "a.furl", "in", "-1"]).0, 0);
        let mut bad = load(s.join("a.furl"));
        // most of the archive is what cannot be packed, and that is in the middle
        let middle = bad.len() / 2;
        bad[middle] ^= 1;
        save(s.join("a.furl"), &bad);
        save(s.join("out/in/2 lost"), "mine");
        let (code, said, complaint) = run(&["x", "a.furl", "-o", "out", "-y"]);
        let there = files_in(&s.join("out/in"));
        assert_eq!((code, there.len()), (1, 3), "{complaint}");
        assert!(there[names[0]] == *data[0] && there[names[1]] == b"mine" && there[names[3]] == *data[3]);
        let lines: Vec<&str> = complaint.lines().collect();
        let named = |line: &str, name| line.starts_with("skipped: ") && line.contains(name) && line.contains(why);
        assert!(lines.len() == 2 && named(lines[0], names[1]) && named(lines[1], names[2]), "{complaint}");
        assert!(said.starts_with("2 files, 500.0 KB"), "{said}");
        let (code, said, complaint) = run(&["t", "a.furl"]);
        let lines: Vec<&str> = complaint.lines().collect();
        assert!(code == 1 && said.is_empty() && lines.len() == 3, "{code}: {said}{complaint}");
        assert!(lines[0].starts_with("damaged: in") && lines[0].contains(names[1]) && lines[1].contains(names[2]));
        assert!(lines[2].contains("2 files are fine"), "{complaint}");
        std::fs::remove_dir_all(s.join("out")).unwrap();
        // somebody who does not know the password gets nothing, and no list
        if !password.is_empty() {
            let (code, said, complaint) = furl(s.path(), &["x", "a.furl", "-o", "out", "-p", "wrong"]);
            assert!(code != 0 && said.is_empty() && complaint.contains("password"), "{code}: {said}{complaint}");
            assert!(!s.join("out").exists());
        }
        std::fs::remove_file(s.join("a.furl")).unwrap();
    }
}
/// The page with the newest state of an archive with versions cannot be read. Whether the power went off or something is damaged, everybody hears of it, and nothing goes that
/// somebody may want.
#[test]
fn a_page_that_nobody_can_read() {
    let s = Scratch::new("cli-page");
    let run = |args: &[&str]| furl(s.path(), args);
    for (i, text) in ["one", "two and more", "number three"].iter().enumerate() {
        save(s.join("in/a.txt"), text);
        assert_eq!(run(&["s", "v.furl", "in"]).0, 0, "{i}");
    }
    let good = load(s.join("v.furl"));
    let count = |page: usize| u64::from_le_bytes(good[page + 8..page + 16].try_into().unwrap());
    let (newer, older) = if count(4096) > count(8192) { (4096, 8192) } else { (8192, 4096) };
    // the older page is of no use to anybody any more
    let mut bytes = good.clone();
    bytes[older + 100] ^= 1;
    save(s.join("v.furl"), &bytes);
    assert_eq!((run(&["t", "v.furl"]).0, run(&["l", "v.furl"]).0), (0, 0));
    assert_eq!(run(&["x", "v.furl", "-o", "newest"]).0, 0);
    assert_eq!(load(s.join("newest/in/a.txt")), b"number three");
    // one bit of what it says, all of its count, or all of it
    for (what, from, to) in [("a byte", 100, 101), ("the count", 8, 16), ("everything", 0, 4096)] {
        let mut bytes = good.clone();
        bytes[newer + from..newer + to].iter_mut().for_each(|b| *b = !*b);
        save(s.join("v.furl"), &bytes);
        let out = format!("out {what}");
        for args in [
            &["t", "v.furl"][..],
            &["l", "v.furl"],
            &["v", "v.furl"],
            &["x", "v.furl", "-o", &out],
            &["x", "v.furl", "in/a.txt", "-o", "one"], // this file has been another one since
            &["x", "v.furl", "*.txt", "-o", "some"],
        ] {
            let (code, said, complaint) = run(args);
            assert_eq!(code, 1, "{what}, {args:?}: {said}");
            assert!(complaint.contains("Furl couldn't read the latest changes"), "{what}, {args:?}: {complaint}");
            assert_eq!(complaint.matches("the latest changes").count(), 1, "{what}, {args:?}: {complaint}");
            assert!(!said.contains("in order"), "{what}, {args:?}: {said}");
        }
        let (code, said, _) = run(&["i", "v.furl"]);
        assert!(code == 1 && said.contains("the latest changes"), "{what}: {code}, {said}");
        // whoever takes something out of it makes another state as well
        save(s.join("d.furl"), &bytes);
        let (code, _, complaint) = run(&["d", "d.furl", "in/a.txt"]);
        assert!(code == 1 && complaint.contains("The new version replaces those changes"), "{what}: {complaint}");
        assert_eq!(load(s.join(&out).join("in/a.txt")), b"two and more", "{what}");
        assert_eq!(
            run(&["x", "v.furl", "-v", "2", "-o", "asked", "-y"]).0,
            0,
            "{what}: whoever asks for a version gets it"
        );
        // nothing goes now, and the number of the lost one is not given to another
        assert_eq!(run(&["f", "v.furl", "--keep", "1"]).0, 1, "{what}");
        let (code, _, complaint) = run(&["s", "v.furl", "in", "--keep", "1"]);
        assert!(code == 1 && complaint.contains("all versions are kept"), "{what}: {complaint}");
        let numbers = |list: String| -> Vec<String> {
            list.lines().skip(1).map(|line| line.split_whitespace().next().unwrap().to_string()).collect()
        };
        let (code, list, _) = run(&["v", "v.furl"]);
        assert_eq!((code, numbers(list)), (0, vec!["1".into(), "2".into(), "4".into()]), "{what}");
        assert_eq!(run(&["t", "v.furl"]).0, 0, "{what}: all is well again");
        assert_eq!(run(&["s", "v.furl", "in", "--keep", "1"]).0, 0, "{what}");
        assert_eq!(numbers(run(&["v", "v.furl"]).1), ["5"], "{what}");
    }
}

/// `-p` protects what it is given for, or nothing happens at all.
#[test]
fn passwords() {
    let s = Scratch::new("cli-passwords");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("letter.txt"), "a letter");
    save(s.join("in/one.txt"), "one");
    assert_eq!(run(&["a", "plain.furl", "in"]).0, 0);
    let before = load(s.join("plain.furl"));
    for command in ["a", "s"] {
        let (code, out, complaint) = run(&[command, "plain.furl", "letter.txt", "-p", "secret"]);
        assert!(code == 1 && out.is_empty() && complaint.contains("isn't encrypted"), "{command}: {out}{complaint}");
        assert!(load(s.join("plain.furl")) == before, "{command}: it was changed");
        assert_eq!(run(&[command, "locked.furl", "letter.txt", "-p", "secret"]).0, 0, "{command}");
        assert_eq!(run(&["t", "locked.furl"]).0, 1, "{command}: anybody can open it");
        assert_eq!(run(&[command, "locked.furl", "in", "-p", "secret"]).0, 0, "{command}: once more");
        assert_eq!(run(&["x", "locked.furl", "-o", command, "-p", "secret"]).0, 0, "{command}");
        assert_eq!(load(s.join(command).join("in/one.txt")), b"one", "{command}");
        std::fs::remove_file(s.join("locked.furl")).unwrap();
    }
    // a script whose variable has nothing in it
    for args in [
        &["a", "new.furl", "in", "-p", ""][..],
        &["s", "new.furl", "in", "-p", ""],
        &["m", "new.furl", "disk.img", "-p", ""],
        &["add", "-p", "", "plain.furl", "in"],
    ] {
        let (code, _, complaint) = run(args);
        assert!(code == 2 && complaint.contains("is empty"), "{args:?}: {code}, {complaint}");
    }
    assert!(!s.join("new.furl").exists() && load(s.join("plain.furl")) == before);
    // whoever only opens one takes nothing for safe
    for password in ["", "superfluous"] {
        assert_eq!(run(&["t", "plain.furl", "-p", password]).0, 0, "{password:?}");
    }
    // files can have passwords of their own, and nothing is known to be wrong with them
    if furl_tests::with_library() {
        save(s.join("two.zip"), zip_with_two_passwords(&s));
        for (password, other) in [("first", "b.txt"), ("second", "a.txt")] {
            let (code, _, complaint) = run(&["t", "two.zip", "-p", password]);
            assert!(code == 1 && !complaint.contains("archive is damaged"), "{password}: {complaint}");
            let told = format!("not tested: {other}: {DAMAGED_OR_LOCKED}");
            assert!(complaint.contains(&told) && complaint.contains("1 files are fine"), "{password}: {complaint}");
        }
    }
}

/// One version for each of the last days, weeks and months. All of these are of the same day; `keep.rs` has tests with all kinds of dates.
#[test]
fn versions_by_date() {
    let s = Scratch::new("cli-dates");
    let run = |args: &[&str]| furl(s.path(), args);
    for i in 1..=5 {
        save(s.join("in/a.txt"), format!("this is version {i}"));
        assert_eq!(run(&["s", "v.furl", "in"]).0, 0);
    }
    let left = || -> Vec<u32> {
        let (code, out, _) = run(&["v", "v.furl"]);
        assert_eq!(code, 0);
        out.lines().filter_map(|line| line.split_whitespace().next()?.parse().ok()).collect()
    };
    let (code, out, _) = run(&["f", "v.furl", "--keep", "3,1d"]);
    assert!(code == 0 && out.contains("3 versions left"), "{code}, {out}");
    assert_eq!(left(), [3, 4, 5]);
    assert_eq!(run(&["s", "v.furl", "in", "--keep", "1d4w12m"]).0, 0);
    assert_eq!(left(), [6]);
    assert_eq!(run(&["x", "v.furl", "-o", "out"]).0, 0);
    assert_eq!(load(s.join("out/in/a.txt")), b"this is version 5");
}

/// Somebody mistypes the number of a version. Then every version stays, and what is right only takes those that were named.
#[test]
fn wrong_numbers_of_versions() {
    let s = Scratch::new("cli-numbers");
    let run = |args: &[&str]| furl(s.path(), args);
    for i in 1..=5 {
        save(s.join("in/a.txt"), format!("this is version {i}"));
        assert_eq!(run(&["s", "v.furl", "in"]).0, 0);
    }
    let before = load(s.join("v.furl"));
    let over = ["4294967296", "4294967297", "18446744073709551617"]; // as u32 they would be 0, 1 and 1
    let words = ["-1", "0", "6", "99", "3-1", "1-", "-", "1-2-3", "1,2", "x", "", "1-99", "0-1", "4-6", "1-4294967297"];
    for word in words.into_iter().chain(over) {
        for args in [&["f", "v.furl", word][..], &["f", "v.furl", "1", word], &["f", "v.furl", word, "1"]] {
            // "-1" is also how fast to pack, which does not matter here
            if word == "-1" && args.len() == 4 {
                continue;
            }
            let (code, out, complaint) = run(args);
            assert!(code != 0 && out.is_empty() && !complaint.is_empty(), "{args:?}: {code}, {out}");
            assert!(load(s.join("v.furl")) == before, "{args:?}: the archive was changed");
        }
    }
    for word in ["0", "-1", "x", "", "1.5"].into_iter().chain(over) {
        for args in [&["f", "v.furl", "--keep", word][..], &["s", "v.furl", "in", "--keep", word]] {
            let (code, _, complaint) = run(args);
            assert!(code == 2 && complaint.contains("--keep needs a number"), "{args:?}: {code}, {complaint}");
            assert!(load(s.join("v.furl")) == before, "{args:?}: the archive was changed");
        }
        for command in ["x", "l", "t", "i"] {
            assert_eq!(run(&[command, "v.furl", "-v", word, "-o", "out"]).0, 2, "{command} -v {word}");
        }
    }
    assert!(run(&["x", "v.furl", "-v", "6", "-o", "out"]).0 == 1 && !s.join("out").exists());
    // the same ones named several times go once, and no others
    let (code, out, _) = run(&["f", "v.furl", "1-2", "2-3", "2"]);
    assert!(code == 0 && out.starts_with("2 versions left"), "{out}");
    for i in 1..=5 {
        let to = format!("version-{i}");
        assert_eq!(run(&["x", "v.furl", "-v", &i.to_string(), "-o", &to]).0, i32::from(i < 4), "version {i}");
        if i > 3 {
            assert_eq!(load(s.join(&to).join("in/a.txt")), format!("this is version {i}").as_bytes());
        }
    }
    assert_eq!(run(&["f", "v.furl", "4-5"]).0, 1, "one has to stay");
    assert_eq!(run(&["t", "v.furl"]).0, 0);
}

/// An archive in which nothing is left can be used again.
#[test]
fn the_last_one_goes() {
    let s = Scratch::new("cli-last");
    let run = |args: &[&str]| furl(s.path(), args);
    for name in ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz", "a.tar.zst"] {
        let kind = name.rsplit('.').next().unwrap();
        if kind != "furl" && (!furl_tests::with_library() || !furl_tests::can_be_made(name)) {
            continue;
        }
        let is = |want: &[(&str, &str)], what: &str| {
            let to = s.fresh();
            let (code, _, complaint) = run(&["x", name, "-o", to.to_str().unwrap()]);
            assert_eq!(code, 0, "{name}, {what}: {complaint}");
            assert_eq!(run(&["t", name]).0, 0, "{name}, {what}");
            let want = want.iter().map(|(n, data)| (n.to_string(), data.as_bytes().to_vec())).collect();
            assert_eq!(files_in(&to), want, "{name}, {what}");
        };
        save(s.join("one.txt"), "");
        assert_eq!(run(&["a", name, "one.txt"]).0, 0, "{name}");
        is(&[("one.txt", "")], "an empty file");
        save(s.join("one.txt"), "not empty any more");
        assert_eq!(run(&["a", name, "one.txt"]).0, 0, "{name}");
        is(&[("one.txt", "not empty any more")], "replaced");
        assert_eq!(run(&["d", name, "one.txt"]).0, 0, "{name}");
        is(&[], "nothing is left");
        let (code, out, _) = run(&["l", name]);
        assert!(code == 0 && out.contains("0 files, 0 folders, 0 bytes") && !out.contains("one.txt"), "{name}: {out}");
        assert_eq!(run(&["a", name, "one.txt"]).0, 0, "{name}");
        is(&[("one.txt", "not empty any more")], "added again");
        let before = load(s.join(name));
        for names in [["one.txt", "nobody.txt"], ["nobody.txt", "one.txt"]] {
            let (code, _, complaint) = run(&["d", name, names[0], names[1]]);
            assert!(code == 1 && complaint.contains("nobody.txt"), "{name}: {code}, {complaint}");
            assert!(load(s.join(name)) == before, "{name}: it was changed, although not all of the names are right");
        }
    }
}

/// What stands in an archive must not look like something that Furl says, nor tell the terminal what to do.
#[test]
fn nobody_puts_words_into_furls_mouth() {
    let s = Scratch::new("cli-words");
    let run = |args: &[&str]| furl(s.path(), args);
    let bad = |text: &str| {
        let marks = ['\u{2028}', '\u{2029}', '\u{202e}', '\u{2066}'];
        text.replace("\r\n", "\n").chars().any(|c| c.is_control() && c != '\n' || marks.contains(&c))
    };
    // the first one would stand in a line of its own, as if it were another file
    let faked = "2026-01-01 00:00               1               1  faked.txt";
    let names = [
        &format!("a\n{faked}"),
        "b\r\u{1b}[2J\u{1b}]0;title\u{7}.txt",
        "tab\tname.txt",
        "c\u{9b}31mred.txt",
        "picture\u{202e}gnp.exe",
        "\u{2066}d.txt",
        "line\u{2028}separator.txt",
        "next\u{85}line.txt",
        "deleted\u{7f}.txt",
        "ordinary Käfer 🐞.txt",
    ];
    let comment = "first line\r\nEncrypted  yes\n\u{1b}[31mred \u{202e}turned";
    let members: Vec<Member> = names.iter().map(|n| member(n, "x")).collect();
    save(s.join("names.zip"), Zip { comment: comment.into(), ..Default::default() }.make(&members));
    save(s.join("names.tar"), tar(&names.map(|n| entry(n, "x"))));
    for archive in ["names.zip", "names.tar"] {
        if archive.ends_with("tar") && !furl_tests::with_library() {
            continue;
        }
        let (code, out, complaint) = run(&["l", archive]);
        assert_eq!(code, 0, "{complaint}");
        assert!(!bad(&out), "{archive}: {out:?}");
        // one line above them and one below
        assert_eq!(out.lines().count(), names.len() + 2, "{archive}: {out}");
        assert!(!out.lines().any(|line| line == faked), "{archive}: {out}");
        assert!(out.contains("ordinary Käfer 🐞.txt"), "{archive}: {out}");
        for args in [&["i", archive][..], &["t", archive], &["x", archive, "-o", "out"], &["x", archive, "-o", "out"]] {
            let (_, out, complaint) = run(args);
            assert!(!bad(&out) && !bad(&complaint), "{args:?}: {out:?} {complaint:?}");
        }
    }
    let (_, out, _) = run(&["i", "names.zip"]);
    let said: Vec<&str> = out.lines().filter(|line| line.starts_with("Encrypted")).collect();
    assert_eq!(said, ["Encrypted  no"], "{out}");
    assert!(out.contains("Comment    first line") && out.contains("           Encrypted  yes"), "{out}");
    let typed = "nobody\n\u{1b}[31mhere";
    let (code, _, complaint) = run(&["x", "names.zip", typed]);
    assert!(code == 1 && complaint.lines().count() == 1 && !bad(&complaint), "{complaint:?}");
    save(s.join("in/a.txt"), "a");
    assert_eq!(run(&["s", "v.furl", "in", "-c", comment]).0, 0);
    let (_, out, _) = run(&["v", "v.furl"]);
    assert!(out.lines().count() == 2 && !bad(&out) && out.contains("first line Encrypted  yes"), "{out:?}");
}

/// Who may do what with new files is up to whoever extracts them (`umask`), and an archive cannot give anybody more. What stands for a device is said, and not made.
#[cfg(target_os = "linux")]
#[test]
fn what_linux_makes() {
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::CommandExt;
    let s = Scratch::new("cli-umask");
    let member = |name: &str, mode: u32, kind: u8| {
        let data = if kind == b'0' { name } else { "" };
        furl_tests::handmade::TarMember { mode, kind, ..entry(name, data) }
    };
    let members = [
        member("program", 0o755, b'0'),
        member("as somebody else", 0o6755, b'0'),
        member("open to all", 0o1777, b'0'),
        member("notes", 0o644, b'0'),
        member("letters", 0o020666, b'3'),
        member("blocks", 0o060666, b'4'),
        member("a pipe", 0o010666, b'6'),
        member("behind them", 0o600, b'0'),
    ];
    save(s.join("made.tar"), tar(&members));
    let tree = concat!(env!("CARGO_MANIFEST_DIR"), "/../furl-tests/tests/trees/linux.furl");
    save(s.join("tree.furl"), load(tree));
    let mut archives = vec![("tree.furl", 0)];
    if furl_tests::with_library() {
        archives.push(("made.tar", 3));
    }
    for (archive, devices) in archives {
        for mask in [0o077, 0o027, 0o022, 0] {
            let what = format!("{archive}, umask {mask:03o}");
            let to = s.fresh();
            let mut program = Command::new(the_program());
            program.args(["x", archive, "-o"]).arg(&to).current_dir(s.path());
            unsafe { program.pre_exec(move || Ok(_ = libc::umask(mask))) };
            let done = program.output().unwrap();
            let complaint = String::from_utf8(done.stderr).unwrap();
            assert_eq!(done.status.code(), Some(i32::from(devices != 0)), "{what}: {complaint}");
            assert_eq!(complaint.lines().filter(|x| x.starts_with("skipped: ")).count(), devices, "{complaint}");
            for name in furl_tests::look(&to).into_keys() {
                let m = std::fs::symlink_metadata(to.join(&name)).unwrap();
                assert!(m.is_file() || m.is_dir() || m.is_symlink(), "{what}: {name} is something else");
                if !m.is_symlink() {
                    assert_eq!(m.mode() & 0o7000, 0, "{what}: {name} has bits that nobody should get");
                    assert_eq!(m.mode() & mask & 0o777, 0, "{what}: {name} is more open than it may be");
                }
            }
            if devices != 0 {
                let mode = std::fs::metadata(to.join("program")).unwrap().mode() & 0o777;
                assert_eq!((load(to.join("program")), mode), (b"program".to_vec(), 0o755 & !mask), "{what}");
                assert_eq!(load(to.join("behind them")), b"behind them", "{what}");
            }
        }
    }
}

/// What is in /proc has no size and is on no disk. It never passes for empty files, and nobody has to keep all versions because of it, unless there was something real.
#[cfg(target_os = "linux")]
#[test]
fn what_linux_makes_up() {
    let s = Scratch::new("cli-proc");
    let run = |args: &[&str]| furl(s.path(), args);
    for args in [&["a", "a.furl", "/proc/version", "in"][..], &["s", "s.furl", "/proc", "in"]] {
        save(s.join("in/a.txt"), "a");
        let (code, _, complaint) = run(args);
        assert!(code == 1 && complaint.contains("its size is unknown"), "{args:?}: {code}, {complaint}");
        assert_eq!(complaint.lines().count(), 1, "{complaint}");
        assert!(run(&["l", args[1]]).1.contains("1 files, "), "{args:?}");
    }
    for (content, left) in [("", 1), ("something real", 2)] {
        let archive = format!("v{left}.furl");
        // as versions before 1.5.7 have packed it
        save(s.join("proc/version"), content);
        assert_eq!(run(&["s", &archive, "proc"]).0, 0);
        let (code, _, complaint) = run(&["s", &archive, "/proc", "--keep", "1"]);
        assert_eq!(code, 1, "{complaint}");
        assert_eq!(run(&["v", &archive]).1.lines().count(), 1 + left, "{content:?}: {complaint}");
    }
}

/// A script types the password as soon as it sees the question. Nothing of it may show or get lost, and that would only happen within some microseconds.
#[test]
fn typing_right_away() {
    use furl_tests::terminal::Terminal;
    let s = Scratch::new("cli-right-away");
    let exe = &the_program();
    save(s.join("in/letter.txt"), "a letter");
    assert_eq!(furl(s.path(), &["a", "locked.furl", "in", "-p", "Käfer"]).0, 0);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..12 {
                    let mut t = Terminal::start(exe, &["t", "locked.furl"], s.path());
                    while !t.screen().contains("Password:") && t.is_running() {
                        std::hint::spin_loop();
                    }
                    t.press("Käfer\r");
                    let (code, screen) = t.end();
                    assert!(code == 0 && !screen.contains("Käfer"), "{code}: {screen:?}");
                }
            });
        }
    });
}

/// Somebody sits at a terminal, and types a password or presses Ctrl+C.
#[test]
fn at_a_terminal() {
    use furl_tests::terminal::Terminal;
    let s = Scratch::new("cli-terminal");
    let exe = &the_program();
    let run = |args: &[&str]| furl(s.path(), args);
    // longer than what is read at once, and with letters of one to four bytes
    let password = "Käfer 🐞 und 漢字 ".repeat(25);
    let password = password.trim_end();
    save(s.join("in/letter.txt"), "a letter");
    assert_eq!(run(&["a", "locked.furl", "in", "-p", password]).0, 0);
    let ask = |args: &[&str]| {
        let t = Terminal::start(exe, args, s.path());
        assert!(t.wait_for("Password:"), "nobody was asked: {}", t.screen());
        t
    };
    let hidden = |screen: &str| {
        // not even a part of it
        let shows = screen.contains("Käfer") || screen.contains("漢字") || screen.contains("🐞");
        assert!(!shows, "the password can be seen: {screen:?}");
    };
    let mut t = ask(&["x", "locked.furl", "-o", "typed"]);
    t.press(&format!("{password}\r"));
    let (code, screen) = t.end();
    assert_eq!(code, 0, "{screen:?}");
    hidden(&screen);
    assert_eq!(load(s.join("typed/in/letter.txt")), b"a letter");
    let mut t = ask(&["t", "locked.furl"]);
    t.press("Käfer 🐞\r");
    let (code, screen) = t.end();
    assert!(code == 1 && screen.contains("password is not correct"), "{code}: {screen:?}");
    hidden(&screen);
    // somebody thinks better of it, with a part of it typed already or not
    for typed in ["", "Käfer"] {
        let mut t = ask(&["x", "locked.furl", "-o", "never"]);
        t.press(typed);
        #[cfg(target_os = "linux")]
        assert!(!t.shows_keys(), "what somebody types can be seen");
        t.interrupt();
        #[cfg(target_os = "linux")]
        {
            t.wait_for("no such text, so this waits for the end");
            assert!(t.shows_keys(), "the terminal does not show any more what somebody types");
        }
        let (code, screen) = t.end();
        assert_eq!(code, 130, "{screen:?}");
        hidden(&screen);
        assert!(!s.join("never").exists());
    }
    // at the very moment in which the question appears, before anybody reads the answer
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                for _ in 0..12 {
                    let mut t = ask(&["x", "locked.furl", "-o", "never"]);
                    t.interrupt();
                    let (code, screen) = t.end();
                    assert_eq!(code, 130, "{screen:?}");
                }
            });
        }
    });
    // Before that, while it still begins. Until it has said how it wants to hear of Ctrl+C the system ends it.
    #[cfg(target_os = "linux")]
    for i in 0..60 {
        let mut t = Terminal::start(exe, &["x", "locked.furl", "-o", "never"], s.path());
        std::thread::sleep(std::time::Duration::from_micros(100 * i));
        t.interrupt();
        let (code, screen) = t.end();
        assert!(code == 130 || code == -libc::SIGINT, "{code}, {screen:?}");
    }
    // in the middle of the work, and more than once, as impatient people do
    let mut content = Content::new("terminal");
    let new: Vec<(String, Vec<u8>)> =
        (0..12).map(|i| (format!("{i}.bin"), content.make(Kind::Code, 30_000_000))).collect();
    new.iter().for_each(|(name, data)| save(s.join("big").join(name), data));
    assert_eq!(run(&["a", "big.furl", "big", "-1"]).0, 0);
    let ways = if cfg!(target_os = "linux") { 2 } else { 1 };
    for way in 0..ways {
        let mut cancelled = 0;
        for _ in 0..30 {
            if cancelled > 1 {
                break;
            }
            let to = s.fresh();
            new.iter().for_each(|(name, _)| save(to.join("big").join(name), "old"));
            let out = to.to_str().unwrap().replace('\\', "/");
            let mut t = Terminal::start(exe, &["x", "big.furl", "-y", "-t", "1", "-o", &out], s.path());
            // as soon as there is something of the new ones
            while std::fs::read_dir(to.join("big")).unwrap().count() == new.len() && t.is_running() {}
            for _ in 0..3 {
                #[cfg(target_os = "linux")]
                if way == 1 {
                    t.terminate();
                    continue;
                }
                t.interrupt();
            }
            let (code, screen) = t.end();
            assert!(code == 130 || code == 0, "way {way}: {code}, {screen:?}");
            // How far it is only grows. The terminal of Windows only passes on what has changed, so nobody can tell there.
            #[cfg(target_os = "linux")]
            {
                let share = |x: &str| x.split_once('%')?.0.trim().parse::<f64>().ok();
                let told: Vec<f64> = screen.split('\r').filter_map(share).collect();
                let right = told.is_sorted() && told.iter().all(|x| (0.0..=100.0).contains(x));
                assert!(right && !told.is_empty(), "way {way}: {told:?}");
            }
            let there = files_in(&to);
            assert_eq!(there.len(), new.len(), "way {way}: something is left behind, or gone: {:?}", there.keys());
            for (name, data) in &new {
                let is = &there[&format!("big/{name}")];
                assert!(is == b"old" || is == data, "way {way}: {name} is neither the old one nor the new one");
                assert!(code == 130 || is == data, "way {way}: {name} is not there, but all went well");
            }
            cancelled += u32::from(code == 130);
            furl_tests::remove_all(&to).unwrap();
        }
        assert!(cancelled > 1, "way {way}: it was always too quick");
    }
}

/// As behind `furl l a.furl | head`: whoever has seen enough goes away, and Furl does not go on for nobody.
#[test]
fn nobody_listens_any_more() {
    use std::io::Read;
    use std::process::Stdio;
    let s = Scratch::new("cli-pipe");
    // far more than a pipe holds
    let names: Vec<String> = (0..20_000).map(|i| format!("a folder/a rather long name of a file {i}.txt")).collect();
    save(s.join("many.zip"), zip(&names.iter().map(|n| member(n, "")).collect::<Vec<_>>()));
    let mut program = Command::new(the_program());
    program.args(["l", "many.zip"]).current_dir(s.path()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut program = program.spawn().unwrap();
    let mut out = program.stdout.take().unwrap();
    let mut head = [0; 100];
    out.read_exact(&mut head).unwrap();
    drop(out);
    // it would wait for ever if it did not notice, and the test with it
    let done = program.wait_with_output().unwrap();
    assert_eq!(done.status.code(), Some(1), "{done:?}");
    assert!(head.starts_with(b"Modified") && done.stderr.is_empty(), "{:?}", String::from_utf8_lossy(&done.stderr));
}

/// Several programs add something to the same archive, or make it, at the same moment. What one of them says it has done is there afterwards, and whoever was refused says so.
#[test]
fn several_at_the_same_moment() {
    let s = Scratch::new("cli-moment");
    for i in 0..6 {
        save(s.join(format!("{i}.txt")), format!("this is {i}"));
    }
    let (mut refused, rounds) = (0, furl_tests::or_long(15, 150));
    for round in 0..rounds {
        let archive = format!("{round}.furl");
        let is_there = round % 3 != 0;
        if is_there {
            assert_eq!(furl(s.path(), &["a", &archive, "0.txt"]).0, 0);
        }
        // somebody who has it open does not matter
        let reader = (round % 3 == 2).then(|| furl_engine::open(&s.join(&archive), "", &Default::default()).unwrap());
        let start = |i: usize| {
            let mut program = Command::new(the_program());
            program.args(["a", &archive, &format!("{i}.txt"), "-q"]).current_dir(s.path());
            program.stderr(std::process::Stdio::piped()).spawn().unwrap()
        };
        let all: Vec<_> = (1..6).map(|i| (i, start(i))).collect();
        let mut want = std::collections::BTreeSet::from_iter(is_there.then_some(0));
        for (i, program) in all {
            let done = program.wait_with_output().unwrap();
            let complaint = String::from_utf8(done.stderr).unwrap();
            match done.status.code().unwrap() {
                0 => _ = want.insert(i),
                code => {
                    let why = ["is open in another program", "changed while Furl was working"];
                    assert!(code == 1 && why.iter().any(|x| complaint.contains(x)), "{code}: {complaint}");
                    refused += 1;
                }
            }
        }
        if let Some(a) = reader {
            assert_eq!(
                (a.entries().len(), a.read(0, 100).unwrap()),
                (1, b"this is 0".to_vec()),
                "{round}: reading goes on"
            );
        }
        let to = s.fresh();
        assert_eq!(furl(s.path(), &["x", &archive, "-o", to.to_str().unwrap()]).0, 0);
        let there: Vec<String> = files_in(&to).into_keys().collect();
        let want: Vec<String> = want.iter().map(|i| format!("{i}.txt")).collect();
        assert_eq!(there, want, "round {round}: something is gone, or there although it was refused");
    }
    assert!(refused != 0, "nobody came in anybody's way, so this says nothing");
}

/// Nobody can be asked here, as in a script. Then only -y replaces what is there.
#[test]
fn files_that_are_there_already() {
    let s = Scratch::new("cli-there");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("a.txt"), "packed");
    assert_eq!(run(&["a", "a.furl", "a.txt"]).0, 0);
    let mine = s.join("out/a.txt");
    for (more, code, stays) in [(&[][..], 1, true), (&["-q"], 1, true), (&["-s"], 0, true), (&["-y"], 0, false)] {
        save(&mine, "mine");
        let (c, _, complaint) = run(&[&["x", "a.furl", "-o", "out"][..], more].concat());
        assert_eq!((c, complaint.contains("-y")), (code, code == 1), "{more:?}: {complaint}");
        assert_eq!(load(&mine), if stays { &b"mine"[..] } else { b"packed" }, "{more:?}");
    }
    // whoever says both means that nothing is lost, whatever comes first
    for both in [["-s", "-y"], ["-y", "-s"]] {
        save(&mine, "mine");
        assert_eq!(run(&["x", "a.furl", "-o", "out", both[0], both[1]]).0, 0, "{both:?}");
        assert_eq!(load(&mine), b"mine", "{both:?}");
    }
    assert_eq!(run(&["x", "a.furl", "-o", "fresh"]).0, 0, "nothing in the way");
}

#[cfg(windows)]
fn system_folder() -> PathBuf {
    Path::new(&std::env::var_os("SystemRoot").unwrap()).join("System32")
}

/// On a processor without AVX2 the program hands over to another build, which `tools/suite.py` puts beside it. Nobody needs such a processor to see that: this copy of the program looks for one thing
/// more than AVX2, which no processor has ever had. `python tools/no_avx2.py test` has it do all that is in here.
#[cfg(target_arch = "x86_64")]
#[test]
fn on_a_processor_without_avx2() {
    use furl_engine::base::processor::{FACTS_7, WITHOUT_AVX2};
    let s = Scratch::new("cli-no-avx2");
    let (built, own, work) = (the_program(), s.join("own"), s.join("wörk with spaces"));
    let looks = |facts: u32| [&[0xf7, 0xc3], &facts.to_le_bytes()[..]].concat(); // test ebx, facts
    let (mut changed, usual) = (load(&built), looks(FACTS_7));
    let places: Vec<usize> = (0..changed.len() - 6).filter(|&i| changed[i..i + 6] == usual).collect();
    if WITHOUT_AVX2 || places.is_empty() && std::env::var_os("FURL_PROGRAM").is_some() {
        return println!("{} is not the usual program", built.display());
    }
    assert_eq!(places.len(), 1, "the program does not look at the processor as this test knows it");
    changed[places[0]..places[0] + 6].copy_from_slice(&looks(FACTS_7 | 1 << 22));
    save(work.join("in/zwei Käfer 🐞.txt"), Content::new("no avx2").make(Kind::Text, 300_000));
    save(work.join("in/deep/code"), Content::new("no avx2").make(Kind::Code, 300_000));
    std::fs::create_dir_all(&own).unwrap();
    let program = own.join(built.file_name().unwrap());
    std::fs::copy(&built, &program).unwrap();
    std::fs::write(&program, changed).unwrap();
    let run = |program: &Path, args: &[&str]| {
        let mut command = Command::new(program);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000); // CREATE_NO_WINDOW
        let done = command.args(args).current_dir(&work).output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (done.status.code().unwrap(), text(done.stdout), text(done.stderr))
    };
    // It is not there, but in the folder that somebody is in, which is not to be trusted. Then there is something of another version, or none at all.
    let refuses = || {
        let (code, out, complaint) = run(&program, &["--version"]);
        assert!((code, &out[..]) == (2, "") && complaint.contains(NO_AVX2), "{code}: {out}{complaint}");
    };
    let other = built.with_file_name(NO_AVX2);
    if other.exists() {
        std::fs::copy(&other, work.join(NO_AVX2)).unwrap();
    }
    refuses();
    #[cfg(windows)]
    std::fs::copy(system_folder().join("version.dll"), own.join(NO_AVX2)).unwrap();
    #[cfg(not(windows))]
    std::fs::copy(work.join("in/deep/code"), own.join(NO_AVX2)).unwrap();
    refuses();
    if !other.exists() {
        return println!("There is no {}", other.display());
    }

    std::fs::copy(&other, own.join(NO_AVX2)).unwrap();
    let (code, version, _) = run(&program, &["--version"]);
    assert_eq!((code, version), (0, run(&built, &["--version"]).1));
    let quiet =
        |program: &Path, args: &[&str]| assert_eq!(run(program, args), (0, String::new(), String::new()), "{args:?}");
    for level in ["-1", "-2", "-3", "-4"] {
        let archives = ["usual", "other"].map(|who| format!("{who}{level}.furl"));
        quiet(&built, &["a", &archives[0], "in", level, "-q"]);
        quiet(&program, &["a", &archives[1], "in", level, "-q"]);
        // all but the index, which has the time in it
        let [usual, other] = archives.each_ref().map(|name| {
            let archive = load(work.join(name));
            let end = u64::from_le_bytes(archive[16..24].try_into().unwrap()) as usize;
            archive[64..end].to_vec()
        });
        assert!(usual == other, "{level}: not the archive that the usual program makes");
        for (who, archive) in [(&program, &archives[0]), (&built, &archives[1])] {
            quiet(who, &["x", archive, "-o", &format!("out of {archive}"), "-q"]);
            same_files(&files_in(&work.join(format!("out of {archive}/in"))), &files_in(&work.join("in")), archive);
        }
    }
    let (code, _, complaint) = run(&program, &["t", "nobody.furl"]);
    assert!(code == 1 && complaint.contains("nobody.furl"), "{code}: {complaint}");
    assert_eq!(run(&program, &["--no-such-option"]).0, 2);
}

/// The real `Furl.sfx`, if it lies beside the program: `build.ps1` and the tests on GitHub put it there.
#[test]
fn archives_that_unpack_themselves() {
    let module = the_program().with_file_name("Furl.sfx");
    if !module.exists() {
        return println!("There is no {}", module.display());
    }
    // One of an earlier build may not be able to read what this one makes, so Furl does not take it.
    let mark = furl_engine::archive::program::MARK.as_bytes();
    assert!(
        load(&module).windows(mark.len()).any(|x| x == mark),
        "{} is not of this build. Make it again: cargo build --profile sizes -p furl-app --features extractor --target-dir \
         target/extractor, and copy target/extractor/sizes/FurlApp.exe there",
        module.display()
    );
    let s = Scratch::new("cli-self");
    save(s.join("in/one.txt"), "one");
    save(s.join("in/deep/zwei Käfer 🐞.txt"), "two");
    save(s.join("more.txt"), "more");
    let run = |args: &[&str]| furl(s.path(), args);
    let start = |name: &str, args: &[&str]| {
        let mut program = Command::new(s.join(name)).args(args).current_dir(s.path()).spawn().unwrap();
        for _ in 0..1200 {
            if let Some(done) = program.try_wait().unwrap() {
                return done.code().unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        _ = program.kill(); // perhaps it shows a message, which nobody will close
        panic!("{name} {args:?} does not come to an end");
    };
    assert_eq!(run(&["a", "a.furl.exe", "in", "more.txt", "-c", "Hello"]).0, 0);
    assert_eq!(run(&["a", "-sfx", "b.furl", "in", "--open", "in\\ONE.txt", "-p", "secret"]).0, 0);
    assert!(s.join("b.furl.exe").exists() && !s.join("b.furl").exists());
    // a whole name that somebody has typed stays, others get the usual end
    assert_eq!(run(&["a", "-sfx", "c", "in", "-q"]).0 + run(&["a", "-sfx", "My setup.EXE", "in", "-q"]).0, 0);
    assert!(s.join("c.furl.exe").exists() && s.join("My setup.EXE").exists());
    assert_eq!(start("My setup.EXE", &["-s", "-o", "mine"]), 0);
    let about = run(&["i", "a.furl.exe"]).1;
    assert!(about.contains("Furl, self-extracting") && about.contains("Hello"), "{about}");
    let about = run(&["i", "b.furl.exe", "-p", "secret"]).1;
    assert!(about.contains("in/one.txt after extraction"), "{about}");
    assert_eq!(run(&["t", "a.furl.exe"]).0, 0);

    // several things get a folder of their own, a single one brings its own along
    assert_eq!(start("a.furl.exe", &["-s"]), 0);
    let names = |folder: &str| files_in(&s.join(folder)).into_keys().collect::<Vec<_>>();
    assert_eq!(names("a"), ["in/deep/zwei Käfer 🐞.txt", "in/one.txt", "more.txt"]);
    assert_eq!(start("a.furl.exe", &["/s", "-omore.txt\\below"]), 1, "where no folder can be");
    assert_eq!(start("a.furl.exe", &["-odd", "-s", "-what"]), 2, "a switch that does not exist");
    assert_eq!(start("b.furl.exe", &["-s", "-o", "to"]), 3, "no password");
    assert_eq!(start("b.furl.exe", &["-s", "-o", "to", "-pwrong"]), 3, "a wrong one");
    assert!(!s.join("to").exists());
    assert_eq!(start("b.furl.exe", &["-s", "-d", "to here", "-p", "secret"]), 0);
    assert_eq!(names("to here"), ["in/deep/zwei Käfer 🐞.txt", "in/one.txt"]);

    // it is still a program when something has changed, and does not pass over damage
    assert_eq!(run(&["d", "a.furl.exe", "in/one.txt"]).0, 0);
    assert_eq!(start("a.furl.exe", &["-s", "-o", "again"]), 0);
    assert_eq!(names("again"), ["in/deep/zwei Käfer 🐞.txt", "more.txt"]);
    let mut bytes = furl_tests::load(s.join("a.furl.exe"));
    let at = std::fs::metadata(&module).unwrap().len() as usize + 70;
    bytes[at] ^= 1;
    save(s.join("bad.furl.exe"), bytes);
    assert_eq!(start("bad.furl.exe", &["-s", "-o", "bad"]), 1);
    // what is no archive that unpacks itself does not become one
    std::fs::copy(&module, s.join("plain.exe")).unwrap();
    assert_eq!(run(&["a", "plain.exe", "more.txt"]).0, 1);
    assert_eq!(furl_tests::load(s.join("plain.exe")), furl_tests::load(&module));
    assert_eq!(run(&["a", "x.furl", "in", "--open", "in/one.txt"]).0, 2);

    // it is built in another way than all other programs, so somebody has to see it unpack something of every kind
    let mut c = Content::new("cli-self");
    for level in ["-1", "-2", "-3", "-4"] {
        let folder = s.fresh();
        a_folder(&mut c).iter().for_each(|(name, data)| save(folder.join(name), data));
        for (i, kind) in Kind::ALL.into_iter().enumerate() {
            save(folder.join(format!("kinds/{i}")), c.make(kind, 100_000));
        }
        let from = folder.to_str().unwrap();
        assert_eq!(run(&["a", "kinds.furl.exe", from, level, "-q"]).0, 0, "{level}");
        assert_eq!(start("kinds.furl.exe", &["-s", "-o", "all"]), 0, "{level}");
        let there = s.join("all");
        let there = if there.join("kinds").exists() { there } else { there.join(folder.file_name().unwrap()) };
        same_files(&files_in(&there), &files_in(&folder), level);
        remove_all(&s.join("all")).unwrap();
        std::fs::remove_file(s.join("kinds.furl.exe")).unwrap();
    }
}

/// Old programs wrote names in the letters of the command line, and passwords in those of Windows. Neither the manifest nor
/// anything else in the program may change what these are.
#[test]
fn archives_of_old_programs() {
    let s = Scratch::new("cli-old");
    let name = b"\x84\x94\x81.txt"; // äöü.txt in most of Europe and in America
    save(s.join("old.zip"), zip(&[Member { flags: 0, ..member(name, "x") }]));
    let (code, list, _) = furl(s.path(), &["l", "old.zip"]);
    assert!(code == 0 && list.contains(&in_old_letters(name)), "{list}");
    assert_eq!(crc32(0, b"x"), 0x8cdc_1683);

    save(s.join("in.txt"), "secret");
    let password = "Straße";
    let options = furl_engine::CreateOptions { password: password.into(), ..Default::default() };
    make(s.join("locked.zip"), &[s.join("in.txt").into()], &options).unwrap();
    assert_eq!(furl(s.path(), &["t", "locked.zip", "-p", password]).0, 0, "a password with a letter beyond ASCII");
    assert_eq!(furl(s.path(), &["t", "locked.zip", "-p", "Strasse"]).0, 1, "a wrong password");
}

/// All kinds that can be made are tested while they still have a name of their own that says nothing about them.
#[test]
fn new_archives_that_are_tested() {
    let s = Scratch::new("cli-tested");
    let run = |args: &[&str]| furl(s.path(), args);
    let mut c = Content::new("cli-tested");
    save(s.join("in/one.txt"), c.make(Kind::Text, 200_000));
    save(s.join("in/deep/zwei Käfer 🐞.bin"), c.make(Kind::Random, 100_000));
    save(s.join("more.txt"), "more");
    let mut names = vec!["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz", "a.tar.xz", "a.tar.bz2", "a.tar.zst"];
    names.retain(|name| furl_tests::can_be_made(name));
    if the_program().with_file_name("Furl.sfx").exists() {
        names.push("a.furl.exe");
    }
    for name in names {
        for password in [None, Some("secret")] {
            if password.is_some() && name.contains(".tar") {
                continue;
            }
            let with = |args: &[&str]| run(&[args, &password.map_or(vec![], |p| vec!["-p", p])].concat());
            let (code, out, complaint) = with(&["a", name, "in", "--test"]);
            assert!(code == 0 && out.trim_end().ends_with(", tested"), "{name}: {code}, {out}{complaint}");
            let (code, out, complaint) = with(&["a", name, "more.txt", "--test"]);
            assert!(code == 0 && out.trim_end().ends_with(", tested"), "{name}: {code}, {out}{complaint}");
            assert_eq!(with(&["t", name]).0, 0, "{name}");
            let list = with(&["l", name]).1;
            assert!(list.contains("more.txt") && list.contains("zwei Käfer"), "{name}: {list}");
            std::fs::remove_file(s.join(name)).unwrap();
        }
    }
    let (code, out, _) = run(&["s", "v.furl", "in", "--test"]);
    assert!(code == 0 && out.trim_end().ends_with(" s, tested"), "{out}");
    save(s.join("in/one.txt"), c.make(Kind::Text, 210_000));
    let (code, out, _) = run(&["s", "v.furl", "in", "--test"]);
    assert!(code == 0 && out.contains("version 2") && out.trim_end().ends_with(" s, tested"), "{out}");
    assert_eq!(run(&["t", "v.furl"]).0, 0);
}

/// `--test` covers everything in a new version, also what an older one has stored. Or `--keep` would delete the last version that still works.
#[test]
fn a_damaged_version_is_never_the_last_one() {
    let s = Scratch::new("cli-last-one");
    let run = |args: &[&str]| furl(s.path(), args);
    let mut c = Content::new("cli-last-one");
    let (older, newer) = (c.make(Kind::Random, 50_000), c.make(Kind::Random, 60_000));
    for (content, seconds) in [(&older, 1_100_000_000), (&newer, 1_200_000_000)] {
        save(s.join("keep.bin"), content);
        // a file that has just been written is read again in any case
        let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(seconds);
        std::fs::File::options().write(true).open(s.join("keep.bin")).unwrap().set_modified(long_ago).unwrap();
        assert_eq!(run(&["s", "b.furl", "keep.bin"]).0, 0);
    }
    let mut all = load(s.join("b.furl"));
    let at = all.windows(64).position(|x| *x == newer[30_000..30_064]).unwrap();
    all[at] ^= 1;
    save(s.join("b.furl"), &all);
    let (code, out, complaint) = run(&["s", "b.furl", "keep.bin", "--test", "--keep", "1"]);
    assert!(code == 1 && !out.contains("tested") && complaint.contains("damaged"), "{code}, {out}{complaint}");
    assert_eq!(run(&["x", "b.furl", "-v", "1", "-o", "first"]).0, 0);
    assert!(load(s.join("first/keep.bin")) == older);
    // the file itself is fine, so it is stored once more
    let (code, out, complaint) = run(&["s", "b.furl", "keep.bin", "--test", "--read-all", "--keep", "1"]);
    assert!(code == 0 && out.contains("tested"), "{code}, {out}{complaint}");
    assert_eq!(run(&["x", "b.furl", "-o", "latest"]).0, 0);
    assert!(load(s.join("latest/keep.bin")) == newer);
}

/// A TAR archive begins with the name of its first file, and one with nothing in it is only known by its own name.
#[test]
fn tar_archives_that_look_like_something_else() {
    let s = Scratch::new("cli-tar-looks");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("MZnotes.txt"), "one short line\n");
    save(s.join("more.txt"), "more");
    if furl_tests::can_be_made("a.tar.gz") {
        assert_eq!(run(&["a", "a.tar.gz", "MZnotes.txt", "--test"]).0, 0);
        assert_eq!(run(&["a", "a.tar.gz", "more.txt"]).0, 0);
        assert_eq!(run(&["x", "a.tar.gz", "-o", "out"]).0, 0);
        assert_eq!(files_in(&s.join("out")).into_keys().collect::<Vec<_>>(), ["MZnotes.txt", "more.txt"]);
    }
    for name in ["last.furl", "last.zip", "last.tar", "last.tar.gz"] {
        if furl_tests::can_be_made(name) {
            assert_eq!(run(&["a", name, "more.txt", "--test"]).0, 0, "{name}");
            let (code, _, complaint) = run(&["d", name, "more.txt", "--test"]);
            assert_eq!(code, 0, "{name}: {complaint}");
        }
    }
}

/// Files with the same contents stay when an archive is extracted over them. They get the time and the attributes of the archive, but nothing changes for other names of theirs.
#[test]
fn files_that_stay() {
    let s = Scratch::new("cli-stay");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("in/a.txt"), "same");
    assert_eq!(run(&["a", "a.furl", "in"]).0, 0);
    let (first, other, linked) = (s.join("first/in/a.txt"), s.join("other.txt"), s.join("second/in/a.txt"));
    save(&first, "same");
    let lock = |on: bool| {
        let mut rights = std::fs::metadata(&first).unwrap().permissions();
        rights.set_readonly(on);
        std::fs::set_permissions(&first, rights).unwrap();
    };
    lock(true);
    assert_eq!(run(&["x", "a.furl", "-o", "first", "-y"]).0, 0);
    let is_locked = std::fs::metadata(&first).unwrap().permissions().readonly();
    if is_locked {
        lock(false);
    }
    assert!(!is_locked, "the archive says that it can be written to");
    save(&other, "same");
    let long_ago = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_211_111_111);
    std::fs::File::options().write(true).open(&other).unwrap().set_modified(long_ago).unwrap();
    std::fs::create_dir_all(linked.parent().unwrap()).unwrap();
    std::fs::hard_link(&other, &linked).unwrap();
    assert_eq!(run(&["x", "a.furl", "-o", "second", "-y"]).0, 0);
    assert_eq!(std::fs::metadata(&other).unwrap().modified().unwrap(), long_ago, "nobody has asked for this one");
    assert_eq!((load(&other), load(&linked)), (b"same".to_vec(), b"same".to_vec()));
}

/// Each frame of an LZ4 file can have checksums or not, and some say nothing about the contents at all.
#[test]
fn checksums_of_lz4() {
    let s = Scratch::new("cli-lz4-checksums");
    let bytes = |hex: &str| -> Vec<u8> {
        (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
    };
    let checked = bytes("04224d187440bd0600008068656c6c6f20ba53ad8f00000000ba53ad8f");
    let plain = bytes("04224d1860408206000080706c616e657400000000");
    let note = bytes("502a4d180100000061");
    for (name, parts, is_checked) in [
        ("checked", vec![&checked], true),
        ("plain", vec![&plain], false),
        ("both", vec![&checked, &plain], false),
        ("other way", vec![&plain, &checked], false),
        ("with a note", vec![&note, &checked], true),
    ] {
        let name = format!("{name}.txt.lz4");
        save(s.join(&name), parts.into_iter().flatten().copied().collect::<Vec<u8>>());
        let (code, out, complaint) = furl(s.path(), &["t", &name]);
        assert_eq!((code, out.contains("no checksums")), (0, !is_checked), "{name}: {out}{complaint}");
    }
}

/// Snapshots from the command line, from the first one to the last one that is left.
#[test]
fn snapshots() {
    let s = Scratch::new("cli-snapshots");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("in/one.txt"), "one");
    save(s.join("in/deep/zwei Käfer 🐞.txt"), "two");
    let (code, out, _) = run(&["s", "diary", "in", "-c", "the beginning"]);
    assert!(code == 0 && out.contains("diary.furl: version 1: 2 files"), "{out}");
    save(s.join("in/one.txt"), "one, but longer");
    std::fs::remove_dir_all(s.join("in/deep")).unwrap();
    assert_eq!(run(&["s", "diary.furl", "in", "-q"]), (0, String::new(), String::new()));
    save(s.join("in/three.txt"), "three");
    assert_eq!(run(&["s", "diary.furl", "in", "--read-all"]).0, 0);
    let (code, list, _) = run(&["v", "diary.furl"]);
    assert!(code == 0 && list.lines().count() == 4 && list.contains("the beginning"), "{list}");
    let about = run(&["i", "diary.furl"]).1;
    assert!(about.contains("Versions   3, this is number 3") && about.contains("2 files"), "{about}");
    let (code, changes, _) = run(&["v", "diary.furl", "2"]);
    let lines: Vec<&str> = changes.lines().collect();
    assert_eq!((code, lines[0], lines.len()), (0, "From version 1 to version 2: 1 changed, 1 gone", 3), "{changes}");
    assert_eq!(
        lines[1..],
        ["Gone         3 bytes  in/deep/zwei Käfer 🐞.txt", "Changed     15 bytes  in/one.txt  (3 bytes before)"]
    );
    assert!(run(&["v", "diary.furl", "1", "3"]).1.starts_with("From version 1 to version 3: 1 new, 1 changed, 1 gone"));
    assert!(run(&["v", "diary.furl", "3", "1"]).1.starts_with("From version 3 to version 1: 1 new, 1 changed, 1 gone"));
    assert_eq!(run(&["v", "diary.furl", "3", "3"]).1.trim_end(), "From version 3 to version 3: nothing is different");
    assert_eq!(run(&["v", "diary.furl", "3", "-q"]).1.lines().count(), 1);
    // without its newest state it says so in any case
    let mut torn = load(s.join("diary.furl"));
    let page = |at: usize| u64::from_le_bytes(torn[at + 8..at + 16].try_into().unwrap());
    let newest = if page(4096) > page(8192) { 4096 } else { 8192 };
    torn[newest..newest + 4096].fill(0);
    save(s.join("torn.furl"), &torn);
    for args in [&["v", "torn.furl"][..], &["v", "torn.furl", "2"], &["v", "torn.furl", "1", "2", "-q"]] {
        let (code, _, complaint) = run(args);
        assert!(code == 1 && complaint.starts_with("furl: "), "{args:?}: {code}, {complaint}");
    }
    let wrong = |numbers: &[&str]| run(&[&["v", "diary.furl"], numbers].concat());
    for (numbers, code, why) in [
        (&["1"][..], 1, "version 1 is the first one"),
        (&["9"], 1, "there is no version 9"),
        (&["1", "x"], 2, "x isn't a version number"),
        (&["1", "2", "3"], 2, "name one version or two"),
    ] {
        let (code_is, out, complaint) = wrong(numbers);
        assert!(code_is == code && out.is_empty() && complaint.contains(why), "{numbers:?}: {complaint}");
    }

    let names = |folder: &str| files_in(&s.join(folder)).into_keys().collect::<Vec<_>>();
    assert_eq!(run(&["x", "diary.furl", "-o", "latest"]).0, 0);
    assert_eq!(names("latest"), ["in/one.txt", "in/three.txt"]);
    assert_eq!(run(&["x", "diary.furl", "-v", "1", "-o", "first"]).0, 0);
    assert_eq!(names("first"), ["in/deep/zwei Käfer 🐞.txt", "in/one.txt"]);
    assert!(run(&["l", "diary.furl", "-v", "2"]).1.contains("1 files"));
    assert_eq!((run(&["t", "diary.furl"]).0, run(&["t", "diary.furl", "-v", "2"]).0), (0, 0));
    let (code, _, complaint) = run(&["l", "diary.furl", "-v", "9"]);
    assert!(code == 1 && complaint.contains("There is no version 9"), "{complaint}");

    // what is added or deleted in the usual way makes a version as well
    save(s.join("more.txt"), "more");
    assert_eq!(run(&["a", "diary.furl", "more.txt"]).0 + run(&["d", "diary.furl", "in/one.txt"]).0, 0);
    assert_eq!(run(&["x", "diary.furl", "-o", "changed"]).0, 0);
    assert_eq!(names("changed"), ["in/three.txt", "more.txt"]);

    let (code, out, _) = run(&["f", "diary.furl", "2-3"]);
    assert!(code == 0 && out.contains("3 versions left"), "{out}");
    for (args, code) in [
        (&["f", "diary.furl", "2"][..], 1), // it has gone already
        (&["f", "diary.furl", "x"], 2),
        (&["f", "diary.furl"], 2),
        (&["f", "diary.furl", "1-9"], 1), // one has to stay
        (&["s", "diary.furl"], 2),
        (&["s", "diary.furl", "in", "-v", "0"], 2),
        (&["s", "diary.furl", "missing"], 1),
        (&["s", "diary.zip", "in"], 1),
        (&["v", "missing.furl"], 1),
    ] {
        assert_eq!(run(args).0, code, "{args:?}");
    }
    let (code, out, _) = run(&["s", "diary.furl", "in", "--keep", "1"]);
    assert!(code == 0 && out.contains("1 version left"), "{out}");
    assert_eq!(run(&["t", "diary.furl"]).0, 0);
    // an ordinary archive has no versions, but it can begin
    assert_eq!((run(&["a", "plain.furl", "in"]).0, run(&["v", "plain.furl"]).0), (0, 1));
    assert_eq!((run(&["s", "plain.furl", "more.txt"]).0, run(&["v", "plain.furl"]).0), (0, 0));
    assert!(run(&["l", "plain.furl", "-v", "1"]).1.contains("in/three.txt"));
}

/// A source that is not there, like a drive that is not plugged in, is no reason to forget what it had. Found by the audit of 1.5.1, where `--keep 1` left
/// nothing.
#[test]
fn a_source_that_is_missing() {
    let s = Scratch::new("cli-missing");
    let run = |args: &[&str]| furl(s.path(), args);
    let latest = || {
        let to = s.fresh();
        assert_eq!(run(&["x", "h.furl", "-o", to.to_str().unwrap()]).0, 0);
        files_in(&to).into_iter().map(|(name, data)| (name, String::from_utf8(data).unwrap())).collect::<Vec<_>>()
    };
    let is = |have: Vec<(String, String)>, want: &[(&str, &str)]| {
        let want: Vec<_> = want.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        assert_eq!(have, want);
    };
    save(s.join("data/deep/main.txt"), "the last good copy");
    save(s.join("notes.txt"), "notes");
    assert_eq!(run(&["s", "h.furl", "data", "notes.txt"]).0, 0);
    std::fs::rename(s.join("data"), s.join("offline")).unwrap();
    save(s.join("notes.txt"), "new notes");
    let (code, _, complaint) = run(&["s", "h.furl", "data", "notes.txt", "--keep", "1"]);
    assert!(
        code == 1 && complaint.contains("skipped: data") && complaint.contains("all versions are kept"),
        "{complaint}"
    );
    is(latest(), &[("data/deep/main.txt", "the last good copy"), ("notes.txt", "new notes")]);
    assert_eq!(run(&["l", "h.furl", "-v", "1"]).0, 0, "the version before has been forgotten");
    // all of it missing
    std::fs::remove_file(s.join("notes.txt")).unwrap();
    assert_eq!(run(&["s", "h.furl", "data", "notes.txt", "--keep", "1"]).0, 1);
    is(latest(), &[("data/deep/main.txt", "the last good copy"), ("notes.txt", "new notes")]);
    // it is there again, and what has been deleted in it is gone; then old versions go as usual
    std::fs::rename(s.join("offline"), s.join("data")).unwrap();
    std::fs::remove_dir_all(s.join("data/deep")).unwrap();
    save(s.join("data/other.txt"), "other");
    save(s.join("notes.txt"), "newer");
    let (code, out, complaint) = run(&["s", "h.furl", "data", "notes.txt", "--keep", "1"]);
    assert!(code == 0 && out.contains("1 version left"), "{out}{complaint}");
    is(latest(), &[("data/other.txt", "other"), ("notes.txt", "newer")]);
    // who no longer names something wants it gone
    assert_eq!(run(&["s", "h.furl", "notes.txt"]).0, 0);
    is(latest(), &[("notes.txt", "newer")]);
}

/// An ordinary archive already has a good copy when it begins keeping versions.
#[test]
fn first_snapshot_with_a_missing_input() {
    let s = Scratch::new("cli-convert-missing");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("data/deep/a"), "original");
    assert_eq!(run(&["a", "h.furl", "data"]).0, 0);
    std::fs::rename(s.join("data"), s.join("away")).unwrap();
    assert_eq!(run(&["s", "h.furl", "data", "--keep", "1"]).0, 1);
    for version in ["1", "2"] {
        assert_eq!(run(&["x", "h.furl", "-v", version, "-o", version]).0, 0);
        assert_eq!(files_in(&s.join(version)), furl_tests::files([("data/deep/a", "original")]));
    }
}

/// The best match for the rest of a snapshot may be older than the last good copy of a locked folder.
#[cfg(windows)]
#[test]
fn snapshots_with_locked_children() {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let s = Scratch::new("cli-locked");
    let run = |args: &[&str]| furl(s.path(), args);
    let note = "src/notes/data.txt";
    let other = "src/other.txt";
    for (first, locked, prior, expected) in [("a", note, "1", "original"), ("s", "src/notes", "2", "latest")] {
        let archive = &format!("{first}.furl");
        save(s.join(other), "other");
        save(s.join(note), "original");
        assert_eq!(run(&[first, archive, "src"]).0, 0);
        if first == "s" {
            std::fs::remove_file(s.join(other)).unwrap();
            save(s.join(note), "latest");
            assert_eq!(run(&["s", archive, "src"]).0, 0);
            save(s.join(other), "other");
        }
        let lock = std::fs::File::options()
            .read(true)
            .share_mode(0)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(s.join(locked))
            .unwrap();
        let (code, _, complaint) = run(&["s", archive, "src", "--read-all", "--keep", "1"]);
        drop(lock);
        assert_eq!(code, 1, "{complaint}");
        let to = s.fresh();
        assert_eq!(run(&["x", archive, "-o", to.to_str().unwrap()]).0, 0);
        assert_eq!(files_in(&to), furl_tests::files([(note, expected), (other, "other")]), "{locked}");
        assert!(complaint.contains("all versions are kept"), "{complaint}");
        let to = s.fresh();
        assert_eq!(run(&["x", archive, "-v", prior, "-o", to.to_str().unwrap()]).0, 0);
        assert_eq!(load(to.join(note)), expected.as_bytes());
        assert_eq!(run(&["s", archive, "src", "--keep", "1"]).0, 0);
        assert_eq!(run(&["v", archive]).1.lines().count(), 2);
        assert_eq!(run(&["t", archive]).0, 0);
    }
}

/// Of every file that could not be read people hear why, and whether the new version has it as it was the last time. If another program has it open, they also hear what they can do about that.
#[cfg(windows)]
#[test]
fn files_that_others_have_open() {
    use furl_tests::system::keep_away_from;
    let s = Scratch::new("cli-in-use");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("in/mail.pst"), "old");
    save(s.join("in/other.txt"), "other");
    assert_eq!(run(&["s", "a.furl", "in"]).0, 0);
    save(s.join("in/mail.pst"), "newer");
    save(s.join("in/new.pst"), "new");
    let locks = ["in/mail.pst", "in/new.pst"].map(|name| keep_away_from(&s.join(name)).unwrap());
    let (code, _, complaint) = run(&["s", "a.furl", "in"]);
    let of = |name: &str| complaint.lines().find(|line| line.contains(name)).unwrap_or_default().to_string();
    assert_eq!(code, 1, "{complaint}");
    assert!(of("mail.pst").ends_with("is open in another program. The new version has the copy from last time."));
    assert!(of("new.pst").ends_with("is open in another program."), "{complaint}");
    assert_eq!(complaint.matches("--shadow-copy").count(), 1, "{complaint}");
    assert!(!run(&["s", "a.furl", "in", "-q"]).2.contains("--shadow-copy"), "nobody who is quiet");
    drop(locks);
    assert_eq!(run(&["x", "a.furl", "-o", "out"]).0, 0);
    assert_eq!(load(s.join("out/in/mail.pst")), b"old");
    // for everything else it makes no sense, and nobody should believe that it does something
    for args in [["a", "b.furl", "in", "--shadow-copy"], ["m", "b.furl", "in", "--shadow-copy"]] {
        let (code, _, complaint) = run(&args);
        assert!(code == 2 && complaint.contains("--shadow-copy is only for s"), "{complaint}");
    }
}

/// What a link leads to can be on a drive that is not plugged in: then the last good copy stays, and so do the versions before. A link that has never led
/// anywhere, or a file that nobody could ever read, must not keep old versions for ever.
#[test]
fn versions_and_links_to_nothing() {
    use furl_tests::system::{keep_away_from, link_to};
    let s = Scratch::new("cli-dead-links");
    let run = |args: &[&str]| furl(s.path(), args);
    let versions = |archive: &str| run(&["v", archive]).1.lines().count() - 1;
    save(s.join("drive/file"), "a file");
    save(s.join("drive/folder/deep/more"), "in a folder");
    save(s.join("in/own"), "own");
    if furl_engine::archive::io::HAS_LINKS || !link_to(&s.join("drive/file"), &s.join("in/to a file")) {
        return println!("Links go into archives as links here, or nobody may make any");
    }
    assert!(link_to(&s.join("drive/folder"), &s.join("in/to a folder")));
    let all = [("in/own", "own"), ("in/to a file", "a file"), ("in/to a folder/deep/more", "in a folder")];
    assert_eq!(run(&["s", "h.furl", "in"]).0, 0);
    std::fs::rename(s.join("drive"), s.join("unplugged")).unwrap();
    for (archive, left, want) in [("h.furl", 3, &all[..]), ("new.furl", 1, &all[..1])] {
        for _ in 0..2 {
            let (code, _, complaint) = run(&["s", archive, "in", "--keep", "1"]);
            let told = complaint.matches("Couldn't find the file or folder this link points to.").count();
            assert_eq!((code, told), (1, 2), "{complaint}");
            assert_eq!(complaint.contains("all versions are kept"), archive == "h.furl", "{complaint}");
            let to = s.fresh();
            assert_eq!(run(&["x", archive, "-o", to.to_str().unwrap()]).0, 0);
            assert_eq!(files_in(&to), furl_tests::files(want.iter().copied()), "{archive}");
        }
        assert_eq!(versions(archive), left, "{archive}");
    }
    // it is there again
    std::fs::rename(s.join("unplugged"), s.join("drive")).unwrap();
    assert_eq!((run(&["s", "h.furl", "in", "--keep", "1"]).0, versions("h.furl")), (0, 1));
    // one that somebody has made lead back does not have what it had, and that is no gap
    std::fs::remove_dir(s.join("in/to a folder")).unwrap();
    assert!(link_to(s.path(), &s.join("in/to a folder")));
    let (code, _, complaint) = run(&["s", "h.furl", "in", "--keep", "1"]);
    assert!(code == 1 && complaint.contains("points back to a folder that contains it"), "{complaint}");
    let to = s.fresh();
    assert_eq!(run(&["x", "h.furl", "-o", to.to_str().unwrap()]).0, 0);
    assert_eq!((files_in(&to), versions("h.furl")), (furl_tests::files(all[..2].iter().copied()), 1));
    std::fs::remove_dir(s.join("in/to a folder")).unwrap();
    // one that somebody else has always had open, until it could be read once
    save(s.join("in/locked"), "locked");
    for (is_known, left) in [(false, 1), (true, 2)] {
        if is_known {
            assert_eq!(run(&["s", "h.furl", "in", "--keep", "1"]).0, 0);
        }
        let Some(_lock) = keep_away_from(&s.join("in/locked")) else { return };
        let (code, _, complaint) = run(&["s", "h.furl", "in", "--read-all", "--keep", "1"]);
        assert!(code == 1 && complaint.contains("skipped: in\\locked"), "{complaint}");
        assert_eq!((complaint.contains("all versions are kept"), versions("h.furl")), (is_known, left), "{complaint}");
    }
}

/// The whole program lets others go first, and makes the same archive.
#[test]
fn in_the_background() {
    let s = Scratch::new("cli-background");
    save(s.join("in/much"), Content::new("background").make(Kind::Code, 30_000_000));
    let archive = |name: &str, options: &[&str]| {
        let mut program = Command::new(the_program());
        furl_tests::system::at_usual_priority(&mut program);
        let mut running =
            program.args(["a", name, "in", "-3", "-q"]).args(options).current_dir(s.path()).spawn().unwrap();
        let mut gave_way = false;
        let code = loop {
            gave_way |= furl_tests::system::lets_others_go_first(&running);
            if let Some(code) = running.try_wait().unwrap() {
                break code;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert!(code.success());
        gave_way
    };
    let usual = archive("a.furl", &[]);
    assert!(archive("b.furl", &["--background"]));
    // on Linux nobody can get back what whoever has started this test has given away
    assert!(!usual || cfg!(not(windows)), "without being asked");
    for name in ["a.furl", "b.furl"] {
        let to = s.fresh();
        assert_eq!(furl(s.path(), &["x", name, "-o", to.to_str().unwrap(), "--background"]).0, 0);
        assert!(files_in(&to.join("in")) == files_in(&s.join("in")), "{name}");
    }
}

/// Whoever passes on a folder may not know what links in there lead to. So Furl says so, and can leave them out.
#[test]
fn links_that_lead_outside() {
    use furl_tests::system::link_to;
    let s = Scratch::new("cli-outside");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("private/letter"), "a letter");
    save(s.join("in/own"), "own");
    if furl_engine::archive::io::HAS_LINKS {
        // links are links there, and nothing comes along; scripts can say the same everywhere
        assert_eq!(run(&["a", "a.furl", "in", "--links-outside", "skip"]).0, 0);
        assert!(!run(&["help"]).1.contains("--links-outside"));
        return;
    }
    if !link_to(&s.join("private/letter"), &s.join("in/letter")) {
        return println!("Nobody may make any links");
    }
    assert!(run(&["help"]).1.contains("--links-outside"));
    for command in ["a", "s"] {
        let new = |options: &[&str]| {
            _ = std::fs::remove_file(s.join("a.furl"));
            let (code, said, complaint) = run(&[&[command, "a.furl", "in"], options].concat());
            assert!(complaint.is_empty() || code != 0, "{complaint}");
            (code, said, complaint, s.join("a.furl").exists() && run(&["l", "a.furl"]).1.contains("letter"))
        };
        for (options, is_in, says) in [
            (
                &[][..],
                true,
                "1 link points outside the files you named (in\\letter). Furl included the files there too.",
            ),
            (&["--links-outside", "follow"], true, ""),
            (&["--links-outside", "skip"], false, "left out: in\\letter: a link to "),
            (&["-q"], true, ""),
            (&["--links-outside", "skip", "-q"], false, ""),
        ] {
            let (code, said, _, packed) = new(options);
            assert_eq!((code, packed), (0, is_in), "{command} {options:?}: {said}");
            assert_eq!(said.contains("link"), !says.is_empty(), "{command} {options:?}: {said}");
            assert!(said.contains(says), "{command} {options:?}: {said}");
        }
        for (value, says) in [("ask", "needs a terminal"), ("no", "needs follow, skip or ask")] {
            let (code, _, complaint, _) = new(&["--links-outside", value]);
            assert!(code == 2 && complaint.contains(says) && !s.join("a.furl").exists(), "{complaint}");
        }
    }
    // several
    assert!(link_to(&s.join("private"), &s.join("in/more")));
    let said = run(&["a", "b.furl", "in"]).1;
    assert!(said.contains("2 links point outside the files you named (such as in\\letter)."), "{said}");
    let said = run(&["a", "c.furl", "in", "--links-outside", "skip"]).1;
    assert_eq!(said.matches("left out: ").count(), 2, "{said}");
}

#[test]
fn a_copy_beside_a_locked_file() {
    let s = Scratch::new("cli-locked-copy");
    let run = |args: &[&str]| furl(s.path(), args);
    let bytes = vec![42; 3000];
    save(s.join("src/first"), &bytes);
    assert_eq!(run(&["s", "h.furl", "src"]).0, 0);
    save(s.join("src/second"), &bytes);
    let Some(_locked) = furl_tests::system::keep_away_from(&s.join("src/first")) else { return };
    let (code, _, complaint) = run(&["s", "h.furl", "src", "--read-all", "--keep", "1"]);
    assert!(code == 1 && complaint.contains("all versions are kept"), "{complaint}");
    assert_eq!(run(&["x", "h.furl", "-o", "out"]).0, 0);
    assert_eq!(files_in(&s.join("out")), furl_tests::files([("src/first", &bytes), ("src/second", &bytes)]));
}

/// Archives of zpaq have versions as well, and all that only looks at them works.
#[test]
fn versions_of_zpaq() {
    let s = Scratch::new("cli-zpaq");
    std::fs::copy("../furl-tests/tests/others/versions.zpaq", s.join("a.zpaq")).unwrap();
    let run = |args: &[&str]| furl(s.path(), args);
    let (code, out, _) = run(&["v", "a.zpaq"]);
    let rows: Vec<Vec<&str>> = out.lines().map(|l| l.split_whitespace().collect()).collect();
    assert!(code == 0 && rows.len() == 4 && rows[0][0] == "Version" && rows[3][0] == "3", "{out}");
    let (code, out, _) = run(&["v", "a.zpaq", "2"]);
    assert!(code == 0 && out.starts_with("From version 1 to version 2: ") && out.contains("Moved"), "{out}");
    let (code, out, _) = run(&["i", "a.zpaq"]);
    assert!(code == 0 && out.contains("Format     ZPAQ") && out.contains("Versions   3, this is number 3"), "{out}");
    for version in ["1", "3"] {
        let to = format!("version {version}");
        let (code, _, err) = run(&["x", "a.zpaq", "-v", version, "-o", &to]);
        assert!(code == 0 && err.is_empty(), "{err}");
        assert_eq!(s.join(&to).join("f/moved/b.bin").exists(), version == "3");
    }
    let (code, _, err) = run(&["x", "a.zpaq", "-v", "4"]);
    assert!(code == 1 && err.contains("There is no version 4"), "{err}");
    for (args, text) in [
        (["f", "a.zpaq", "1"], "Furl can only delete versions from .furl archives."),
        (["s", "a.zpaq", "version 1"], "Furl can only save versions in .furl archives."),
        (["d", "a.zpaq", "f/a.txt"], "read-only"),
    ] {
        let (code, _, err) = run(&args);
        assert!(code == 1 && err.contains(text), "{args:?}: {err}");
    }
    // most other kinds have none, and never will
    save(s.join("b.zip"), zip(&[member("a", "1")]));
    let (code, _, err) = run(&["v", "b.zip"]);
    assert!(code == 1 && err.contains("doesn't keep versions"), "{err}");
}

/// What lies in an archive in an archive comes out without extracting that one first, also from an earlier version. Nobody can change it in there.
#[test]
fn archives_in_an_archive() {
    let s = Scratch::new("cli-inside");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("in/deep/two.txt"), "two");
    std::fs::create_dir_all(s.join("all/more")).unwrap();
    for n in ["first", "second"] {
        save(s.join("in/one.txt"), n);
        for args in [["a", "all/more/inner.furl", "in", "-q"], ["s", "outer.furl", "all", "-q"]] {
            let (code, _, complaint) = run(&args);
            assert_eq!(code, 0, "{args:?}: {complaint}");
        }
    }
    let inner = "outer.furl/all/more/inner.furl";
    let (code, said, complaint) = run(&["l", inner]);
    assert!(code == 0 && said.contains("in/deep/two.txt") && said.contains("in/one.txt"), "{said}{complaint}");
    for (number, want) in [("1", "first"), ("2", "second")] {
        let to = format!("to {number}");
        let (code, said, complaint) = run(&["x", inner, "in/one.txt", "-v", number, "-o", &to]);
        assert_eq!(code, 0, "{said}{complaint}");
        let there = files_in(&s.join(&to));
        assert_eq!(there.into_iter().collect::<Vec<_>>(), [("in/one.txt".to_string(), want.as_bytes().to_vec())]);
    }
    assert_eq!((run(&["t", inner]).0, run(&["i", inner]).0), (0, 0));
    let before = load(s.join("outer.furl"));
    for args in [["d", inner, "in/one.txt"], ["a", inner, "in"], ["s", inner, "in"]] {
        let (code, said, complaint) = run(&args);
        assert!(code == 1 && complaint.contains("Extract it first"), "{args:?}: {said}{complaint}");
    }
    let (code, _, complaint) = run(&["l", "outer.furl/all/none.furl"]);
    assert!(code == 1 && complaint.contains("none.furl"), "{complaint}");
    assert!(load(s.join("outer.furl")) == before);
}

/// Names from an old version say nothing about the latest one, which is what deleting changes.
#[test]
fn versions_can_only_be_read() {
    let s = Scratch::new("cli-read-only");
    let run = |args: &[&str]| furl(s.path(), args);
    save(s.join("in/first.txt"), "1");
    assert_eq!(run(&["s", "h.furl", "in"]).0, 0);
    std::fs::rename(s.join("in/first.txt"), s.join("in/second.txt")).unwrap();
    assert_eq!(run(&["s", "h.furl", "in"]).0, 0);
    let before = load(s.join("h.furl"));
    for args in [
        &["d", "h.furl", "in"][..],
        &["a", "h.furl", "in"],
        &["s", "h.furl", "in"],
        &["f", "h.furl", "2"],
        &["v", "h.furl"],
    ] {
        let (code, _, complaint) = run(&[args, &["-v", "1"]].concat());
        assert!(code == 2 && complaint.contains("-v is only for"), "{args:?}: {code}, {complaint}");
        assert!(load(s.join("h.furl")) == before, "{args:?} has changed the archive");
    }
    for command in ["x", "l", "t", "i"] {
        assert_eq!(run(&[command, "h.furl", "-v", "1"]).0, 0, "{command}");
    }
}

/// Whether a file was named or found in a folder makes no difference.
#[test]
fn what_is_left_out() {
    let s = Scratch::new("cli-exclude");
    let run = |args: &[&str]| furl(s.path(), args);
    for name in ["root.tmp", "keep.txt", "sub/child.tmp", "sub/keep.txt", "build/out.txt"] {
        save(s.join(name), name);
    }
    let all = ["root.tmp", "keep.txt", "sub", "build", "-x", "*.tmp", "-x", "build"];
    for (command, archive) in [("a", "a.furl"), ("a", "a.zip"), ("s", "h.furl")] {
        assert_eq!(run(&[&[command, archive][..], &all].concat()).0, 0, "{archive}");
        let to = s.fresh();
        assert_eq!(run(&["x", archive, "-o", to.to_str().unwrap()]).0, 0, "{archive}");
        assert_eq!(files_in(&to).into_keys().collect::<Vec<_>>(), ["keep.txt", "sub/keep.txt"], "{archive}");
    }
}

/// Windows lets these names stand side by side even though Unicode lowercases both to the same thing.
#[test]
fn distinct_names_stay_distinct() {
    let s = Scratch::new("cli-distinct");
    let run = |args: &[&str]| furl(s.path(), args);
    let (one, two) = ("Maße.txt", "Maẞe.txt");
    save(s.join(one), "one");
    save(s.join(two), "two");
    assert_eq!(run(&["a", "both.furl", one, two]).0, 0);
    assert_eq!(run(&["x", "both.furl", one, "-o", "first"]).0, 0);
    assert_eq!(files_in(&s.join("first")), furl_tests::files([(one, "one")]));
    assert_eq!(run(&["d", "both.furl", one]).0, 0);
    assert_eq!(run(&["a", "some.zip", one, two, "-x", "M*ße.txt"]).0, 0);
    for archive in ["both.furl", "some.zip"] {
        let to = s.fresh();
        assert_eq!(run(&["x", archive, "-o", to.to_str().unwrap()]).0, 0);
        assert_eq!(files_in(&to), furl_tests::files([(two, "two")]));
    }
}

#[test]
fn folders_without_entries() {
    let s = Scratch::new("cli-implicit");
    let run = |args: &[&str]| furl(s.path(), args);
    let docs = if cfg!(windows) { "docs" } else { "Docs" };
    let contents = [("Docs/a", "one"), ("Docs/sub/b", "two"), ("Docs2/c", "three"), ("other", "four")];
    let members = contents.map(|(name, data)| member(name, data));
    save(s.join("tree.zip"), zip(&members));
    assert_eq!(run(&["x", "tree.zip", docs, "-o", "first"]).0, 0);
    assert_eq!(files_in(&s.join("first")), furl_tests::files(contents[..2].iter().copied()));
    assert_eq!(run(&["d", "tree.zip", "Doc"]).0, 1);
    assert_eq!(run(&["d", "tree.zip", "Docs/"]).0, 0);
    assert_eq!(run(&["x", "tree.zip", "-o", "left"]).0, 0);
    assert_eq!(files_in(&s.join("left")), furl_tests::files(contents[2..].iter().copied()));
}

#[test]
fn a_file_in_place_of_a_folder() {
    let s = Scratch::new("cli-file-in-the-way");
    let run = |args: &[&str]| furl(s.path(), args);
    std::fs::create_dir(s.join("photos")).unwrap();
    let folder = s.join("photos");
    furl_engine::archive::io::set_folder_times(&folder, 132_444_736_000_000_000).unwrap();
    #[cfg(windows)]
    furl_tests::system::set_attributes(&folder, true, false);
    save(s.join("out/photos"), "mine");
    let before = furl_tests::look(&s.join("out"));
    for name in ["work.furl", "work.zip"] {
        assert_eq!(run(&["a", name, "photos"]).0, 0);
        let (code, _, complaint) = run(&["x", name, "-s", "-o", "out"]);
        assert_eq!(furl_tests::look(&s.join("out")), before);
        assert!(code == 1 && complaint.contains("photos"), "{complaint}");
        assert_eq!(run(&["x", name, "-o", "out/photos"]).0, 1);
    }
}

/// Images of disks that lie in files. Real drives are for people.
#[test]
fn images() {
    let s = Scratch::new("cli-images");
    let run = |args: &[&str]| furl(s.path(), args);
    // the program runs in another folder
    let volumes = std::path::absolute(concat!(env!("CARGO_MANIFEST_DIR"), "/../furl-tests/tests/images/volumes.furl"));
    let (code, _, complaint) = run(&["x", volumes.unwrap().to_str().unwrap()]);
    assert_eq!(code, 0, "{complaint}");
    let (code, out, _) = run(&["m", "backup", "small clusters.img", "large sectors.img"]);
    assert!(code == 0 && out.contains("small clusters.vhdx: 6.29 MB, of which 2."), "{out}");
    assert!(out.contains("pagefile.sys (358.4 KB)") && out.contains("backup.furl: version 1: 2 files"), "{out}");
    let (code, out, _) = run(&["image", "backup.furl", "large sectors.img"]);
    assert!(code == 0 && out.contains("backup.furl: version 2: 1 files"), "{out}");
    assert_eq!((run(&["t", "backup.furl"]).0, run(&["x", "backup.furl", "-v", "1", "-o", "first"]).0), (0, 0));
    let names: Vec<String> = files_in(&s.join("first")).into_keys().collect();
    assert_eq!(names, ["large sectors.vhdx", "small clusters.vhdx"]);
    std::fs::create_dir_all(s.join("folder")).unwrap();
    for (args, code) in [
        (&["m", "backup.furl"][..], 2),
        (&["m", "backup.furl", "folder"], 1),
        (&["m", "backup.furl", "missing.vhdx"], 1),
        (&["m", "backup.zip", "large sectors.img"], 1),
        (&["m", "backup.furl", "large sectors.img", "-p", "secret"], 1), // it has no password
    ] {
        assert_eq!(run(args).0, code, "{args:?}");
    }
    assert_eq!(run(&["v", "backup.furl"]).1.lines().count(), 3, "what did not work is no version");
}

/// Somebody ends the program at any moment. All versions that were there before are still there and complete, and it can go on.
#[test]
fn killed_at_any_moment() {
    use furl_engine::{Archive, open, open_version};
    let s = Scratch::new("cli-killed");
    let mut c = furl_tests::Content::new("cli-killed");
    let never = furl_engine::StopToken::new();
    let archive = s.join("a.furl");
    for i in 0..60 {
        let size = c.rng.size(150_000);
        save(s.join(format!("in/{}/{i}.dat", i % 7)), c.any(size));
    }
    let list = |a: &dyn Archive| a.entries().iter().map(|e| (e.path.clone(), e.checksum)).collect::<Vec<_>>();
    let start = std::time::Instant::now();
    assert_eq!(furl(s.path(), &["s", "a.furl", "in"]).0, 0);
    let mut usual = start.elapsed().as_micros() as usize;
    let mut known = std::collections::BTreeMap::from([(1, list(&*open(&archive, "", &never).unwrap()))]);
    let (mut killed, mut done) = (0, 0);
    for round in 0..furl_tests::or_long(40, 600) {
        let before = std::fs::read(&archive).unwrap();
        for _ in 0..3 {
            let path = s.join(format!("in/{}/{}.dat", c.rng.below(7), c.rng.below(70)));
            let size = c.rng.size(100_000);
            save(path, c.any(size));
        }
        let some = known.keys().copied().filter(|_| c.rng.one_in(2)).collect::<Vec<u32>>();
        let forgets = known.len() > 4 && some.len() < known.len() && !some.is_empty() && c.rng.one_in(2);
        let mut args = vec![if forgets { "f" } else { "s" }.to_string(), "a.furl".into(), "-q".into()];
        if forgets {
            args.extend(some.iter().map(u32::to_string))
        } else {
            args.push("in".into())
        }
        let mut program = Command::new(the_program()).args(&args).current_dir(s.path()).spawn().unwrap();
        let start = std::time::Instant::now();
        std::thread::sleep(std::time::Duration::from_micros(c.rng.below(usual + usual / 3) as u64));
        let ended = program.try_wait().unwrap();
        _ = program.kill();
        assert!(ended.is_none_or(|e| e.success()), "round {round}: {args:?}");
        let code = program.wait().unwrap();
        if ended.is_some() {
            (done, usual) = (done + 1, (usual + start.elapsed().as_micros() as usize) / 2);
        } else {
            killed += usize::from(!code.success());
        }
        let what = format!("round {round}, {args:?}, {code:?}");
        let a = open(&archive, "", &never).unwrap_or_else(|e| panic!("{what}: {e}"));
        a.test(furl_engine::NO_PROGRESS, &never).unwrap_or_else(|e| panic!("{what}: {e}"));
        let there: Vec<u32> = a.info().versions.iter().map(|v| v.number).collect();
        drop(a);
        let all: Vec<u32> = known.keys().copied().collect();
        if forgets {
            let rest: Vec<u32> = all.iter().copied().filter(|n| !some.contains(n)).collect();
            assert!(there == all || there == rest, "{what}: {there:?} of {all:?}");
            known.retain(|n, _| there.contains(n));
        } else {
            assert!(
                there.starts_with(&all) && there.len() <= all.len() + 1,
                "{what}: {there:?}, and there were {all:?}"
            );
        }
        for n in there {
            let now = list(&*open_version(&archive, "", n, &never).unwrap());
            assert_eq!(*known.entry(n).or_insert_with(|| now.clone()), now, "{what}: version {n}");
        }
        if code.success() && !forgets {
            assert!(
                known.len() == all.len() + 1 && std::fs::read(&archive).unwrap() != before,
                "{what}: nothing has come of it"
            );
        }
    }
    println!("killed {killed} times, came to an end {done} times");
    assert!(killed > 5, "it was never killed, so this says nothing");
    assert_eq!(furl(s.path(), &["s", "a.furl", "in"]).0, 0);
    assert_eq!(furl(s.path(), &["f", "a.furl", "--keep", "1"]).0, 0);
    let size = std::fs::metadata(&archive).unwrap().len();
    assert_eq!(furl(s.path(), &["s", "fresh.furl", "in"]).0, 0);
    let best = std::fs::metadata(s.join("fresh.furl")).unwrap().len();
    assert!(size < best + best / 2 + 5000, "{size} bytes are left, and {best} would do");
}
