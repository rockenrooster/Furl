//! Archives of other kinds: made by the engine, and put together by hand with everything that is unusual, old, hostile or
//! broken about them.
use std::fs;
use std::ops::Range;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use furl_engine::archive::io::{BadDisk, CASE_MATTERS, HAS_LINKS, pretend_bad, repair};
use furl_engine::archive::other::pack::{Method, pack_part};
use furl_engine::*;
use furl_tests::handmade::*;
use furl_tests::packers::{Packer, Wrap};
use furl_tests::system::{add_peculiar_files, make_sparse, odd_names, set_attributes, write_at};
use furl_tests::*;

#[path = "formats/zpaq.rs"]
mod zpaq_files;

// ---- looking at them

/// Opens an archive, compares what it lists, reads single files, extracts everything, tests it.
struct Expected<'a> {
    files: &'a Files,
    /// What `test()` says.
    sound: bool,
    /// Devices and the like, and links where there are none.
    refused: usize,
    format: Option<Format>,
    password: &'a str,
}
fn just(files: &Files) -> Expected<'_> {
    Expected { files, sound: true, refused: 0, format: None, password: "" }
}
fn of(files: &Files, format: Format) -> Expected<'_> {
    Expected { format: Some(format), ..just(files) }
}
#[track_caller]
fn expect(s: &Scratch, path: &Path, e: Expected, what: &str) -> Box<dyn Archive> {
    let a = good(open_with(path, e.password), &format!("{what}: open"));
    assert!(!a.info().damaged, "{what}: is said to be damaged");
    if let Some(format) = e.format {
        assert_eq!(a.info().format, format, "{what}: format is {}", a.info().format_name);
    }
    let mut count = 0;
    for (i, x) in a.entries().iter().enumerate().filter(|(_, x)| !x.is_folder()) {
        count += 1;
        let Some(data) = e.files.get(&shown_path(&x.path)) else { continue }; // refused, or extracting complains
        assert_eq!(x.size, data.len() as u64, "{what}: size of {}", x.path);
        let read = good(a.whole(i), &format!("{what}: read {}", x.path));
        assert!(read == *data, "{what}: read {} gives something else", x.path);
        let part = data.len() / 2;
        let read = good(a.read(i as u32, part as u64), &format!("{what}: read the beginning of {}", x.path));
        assert!(read == data[..part], "{what}: the beginning of {}", x.path);
    }
    assert_eq!(count, e.files.len() + e.refused, "{what}: files listed");
    assert_eq!(count, a.info().files as usize, "{what}: files counted");
    let t = a.check();
    if e.sound {
        good(t, &format!("{what}: test"));
    } else {
        fails(t, Errc::Corrupt, &format!("{what}: test"));
    }
    let to = s.fresh();
    let r = a.extract_all(&to);
    if e.sound {
        let r = good(r, &format!("{what}: extract"));
        assert_eq!(r.skipped.len(), e.refused, "{what}: files skipped");
    }
    same_files(&files_in(&to), e.files, what);
    remove_all(&to).unwrap();
    a
}
/// What becomes of links: where there are some they are files that say where they lead, elsewhere they are refused. Returns how many are.
fn add_links(files: &mut Files, links: &[(&str, &str)]) -> usize {
    if !HAS_LINKS {
        return links.len();
    }
    files.extend(links.iter().map(|(name, to)| (name.to_string(), to.as_bytes().to_vec())));
    0
}
/// Extracts whatever can be had, and says whether there was a complaint.
fn salvage(s: &Scratch, a: &dyn Archive) -> (Files, bool) {
    let to = s.fresh();
    let r = a.extract_all(&to);
    let files = files_in(&to);
    remove_all(&to).unwrap();
    (files, r.map_or(true, |r| !r.skipped.is_empty()))
}
fn contains(all: &[u8], part: impl AsRef<[u8]>) -> bool {
    let part = part.as_ref();
    all.windows(part.len()).any(|w| w == part)
}

// ---- made by the engine

struct Made {
    format: Format,
    name: &'static str,
    exact_times: bool,
    attributes: bool,
}
const fn made(format: Format, name: &'static str, exact: bool) -> Made {
    Made { format, name, exact_times: exact, attributes: exact }
}
const KINDS: [Made; 7] = [
    made(Format::Zip, "a.zip", true),
    made(Format::SevenZip, "a.7z", true),
    made(Format::Tar, "a.tar", false),
    made(Format::TarGz, "a.tar.gz", false),
    made(Format::TarBz2, "a.tar.bz2", false),
    made(Format::TarXz, "a.tar.xz", false),
    made(Format::TarZst, "a.tar.zst", false),
];
/// Those that this system has what it takes for.
fn kinds() -> impl Iterator<Item = &'static Made> {
    KINDS.iter().filter(|k| is_makeable(k.format))
}
/// Leaves out what this kind cannot keep.
fn as_kept(mut t: Tree, k: &Made) -> Tree {
    for x in t.values_mut() {
        if !k.exact_times {
            x.modified /= 10_000_000;
        }
        if !k.attributes || x.folder {
            x.attributes = 0;
        }
        if x.folder {
            x.modified = 0;
        }
    }
    t
}
/// The highest level is only something of its own for Furl's own archives. Whoever forgets it somewhere gets the quickest one instead.
#[test]
fn ultra_is_maximum_for_others() {
    let s = Scratch::new("ultra-others");
    let mut content = Content::new("ultra-others");
    let folder = s.join("in");
    (0..3).for_each(|i| save(folder.join(format!("{i}.txt")), content.make(Kind::Text, 150_000)));
    for k in kinds() {
        for password in if k.format == Format::Zip { &["", "x"][..] } else { &[""] } {
            let sizes = [Level::Fast, Level::Maximum, Level::Ultra].map(|level| {
                let options = CreateOptions { level, password: password.to_string(), ..Default::default() };
                let made = create(&s.join(k.name), &inputs_in(&folder), &options, NO_PROGRESS, &StopToken::new());
                good(made, &format!("{}, {level:?}", k.name)).bytes_packed
            });
            assert_eq!(sizes[1], sizes[2], "{}, password {password:?}: {sizes:?}", k.name);
            assert!(k.format == Format::Tar || sizes[0] > sizes[1], "{}: all levels do the same: {sizes:?}", k.name);
        }
    }
}

#[test]
fn archives_we_make() {
    let s = Scratch::new("made");
    let mut content = Content::new("made");
    let folder = s.join("in");
    some_files(&folder, &mut content, 40, or_long(60_000, 300_000));
    fs::create_dir_all(folder.join("empty folder/nested")).unwrap();
    save(folder.join("nothing"), "");
    save(folder.join("docs/large.bin"), content.make(Kind::Mixed, or_long(1_500_000, 20_000_000)));
    save(folder.join("locked.txt"), content.make(Kind::Text, 5000));
    set_attributes(&folder.join("locked.txt"), true, true);
    // too long for old TAR
    save(folder.join("n".repeat(150) + ".txt"), content.make(Kind::Text, 100));
    let tree = look(&folder);
    for k in kinds() {
        let mut last = u64::MAX;
        for level in Level::ALL {
            if quick() && matches!(level, Level::Fast | Level::Maximum) {
                continue;
            }
            let what = format!("{}, {level:?}", k.name);
            let archive = s.join(k.name);
            let r = good(pack(&archive, &folder, &at_level(level)), &format!("{what}: create"));
            assert_eq!((r.bytes_packed, r.files), (fs::metadata(&archive).unwrap().len(), 44), "{what}: counts");
            if !matches!(k.format, Format::Tar | Format::TarBz2) {
                assert!(r.bytes_packed <= last.saturating_add(last / 20), "{what}: larger than a lower level");
            }
            last = r.bytes_packed;
            let a = good(open_with(&archive, ""), &what);
            let info = a.info();
            assert_eq!((info.format, info.can_change), (k.format, true), "{what}");
            assert_eq!((info.files, info.encrypted), (44, false), "{what}");
            assert_eq!(info.has_checksums, k.format != Format::Tar, "{what}: checksums");
            good(a.check(), &format!("{what}: test"));
            let to = s.fresh();
            good(a.extract_all(&to), &format!("{what}: extract"));
            same(&as_kept(tree.clone(), k), &as_kept(look(&to), k), &what);
        }
        // the same however many threads there are
        let archives = [1, 3, 16].map(|threads| {
            let archive = s.join(format!("{threads}{}", k.name));
            good(pack(&archive, &folder, &CreateOptions { threads, ..Default::default() }), k.name);
            load(archive)
        });
        assert!(archives.iter().all(|a| *a == archives[0]), "{}: depends on the number of threads", k.name);
    }
    // a format that the name does not say
    let photos = s.join("photos.cbz");
    let zip = CreateOptions { format: Some(Format::Zip), ..Default::default() };
    good(pack(&photos, &folder, &zip), "ZIP by another name");
    assert_eq!(good(open_with(&photos, ""), "ZIP by another name").info().format, Format::Zip);
    // names of archives that only others can make
    for name in ["a.rar", "a.iso", "notes.txt.gz", "A.CAB"] {
        fails(pack(s.join(name), &folder, &CreateOptions::default()), Errc::Unsupported, name);
        assert!(!s.join(name).exists(), "creating {name} left something behind");
    }
    // nothing at all
    fs::create_dir_all(s.join("none")).unwrap();
    for k in kinds() {
        let archive = s.join(format!("empty {}", k.name));
        good(make(&archive, &[input(s.join("none"), "none")], &CreateOptions::default()), k.name);
        let a = good(open_with(&archive, ""), k.name);
        assert_eq!((a.info().folders, a.info().files), (1, 0), "{}: one empty folder", k.name);
    }
}
/// Rights, links and names that Windows does not know.
#[test]
fn peculiar_files() {
    let s = Scratch::new("peculiar");
    let (all, folder) = (s.join("all"), s.join("all/in"));
    if !add_peculiar_files(&folder, false) {
        return println!("there is nothing of that kind here");
    }
    let tree = look(&all);
    const OWN: Made = made(Format::Furl, "a.furl", true);
    for k in kinds().chain([&OWN]) {
        let kept = |t: Tree| as_kept(t, &Made { attributes: true, ..*k });
        let archive = s.join(k.name);
        good(make(&archive, &[folder.clone().into()], &CreateOptions::default()), k.name);
        for what in ["new", "changed"] {
            let what = format!("{}, {what}", k.name);
            let a = good(open_with(&archive, ""), &what);
            good(a.check(), &what);
            let to = s.fresh();
            let r = good(a.extract_all(&to), &what);
            assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
            same(&kept(tree.clone()), &kept(look(&to)), &what);
            drop(a);
            save(s.join("more"), "more");
            for source in [s.join("more"), folder.join("usual")] {
                let u = UpdateRequest { add: vec![input(source, "in/usual")], ..Default::default() };
                good(change(&archive, &u, &CreateOptions::default()), &what);
            }
        }
    }
    // a link that somebody names leads to what is meant, if there is anything
    let links = ["to a file", "to nothing"].map(|name| folder.join(name).into());
    good(make(s.join("b.furl"), &links, &CreateOptions::default()), "links");
    let to = s.fresh();
    good(good(open_with(s.join("b.furl"), ""), "links").extract_all(&to), "links");
    let there = look(&to);
    assert_eq!(there["to a file"], tree["in/usual"]);
    assert_eq!(there["to nothing"], tree["in/to nothing"]);
}
/// What is peculiar about the files that go into an archive, or about its own name.
#[test]
fn peculiar_sources() {
    let s = Scratch::new("sources");
    let count = AtomicU32::new(0);
    let file = |name: &Path, data: &str| {
        let p = s.join(count.fetch_add(1, Ordering::Relaxed).to_string()).join(name);
        save(&p, data);
        p
    };
    let named = |name: &str, data| file(Path::new(name), data);
    let (one, two) = (named("readme.txt", "1"), named("README.txt", "2"));
    let (new_one, new_two) = (named("readme.txt", "3"), named("readme.txt", "4"));
    let odd = odd_names();
    let halves = [file(Path::new(&odd[0].0), "d83d"), file(Path::new(&odd[1].0), "d83e")];
    let docs = named("docs/a.txt", "7").parent().unwrap().to_path_buf();
    let more_docs = named("docs/a.txt", "8").parent().unwrap().to_path_buf();
    let all = CreateOptions::default();
    let list = |paths: &[&Path]| -> Vec<Input> { paths.iter().map(|p| p.to_path_buf().into()).collect() };
    for name in ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.zst"].into_iter().filter(|name| can_be_made(name)) {
        let what = format!("{name} from files of the same name");
        let archive = s.join(name);
        // different files, and one of them twice
        let r = good(make(&archive, &list(&[&one, &two, &one]), &all), &what);
        assert_eq!((r.files, r.skipped.len()), (2, 0), "{what}: count");
        let second = if CASE_MATTERS { "README.txt" } else { "README (2).txt" };
        expect(&s, &archive, just(&files([("readme.txt", "1"), (second, "2")])), &what);
        // new ones replace the old one of that name, but not one that just has the number they would get
        let u = UpdateRequest { add: list(&[&new_one, &new_two]), ..Default::default() };
        good(change(&archive, &u, &all), &format!("{what}: update"));
        let third = if CASE_MATTERS { "readme (2).txt" } else { "readme (3).txt" };
        let now = files([("readme.txt", "3"), (third, "4"), (second, "2")]);
        expect(&s, &archive, just(&now), &format!("{what}: update"));
        // folders become one
        good(make(&archive, &list(&[&docs, &more_docs]), &all), &format!("{what}: folders"));
        expect(&s, &archive, just(&files([("docs/a.txt", "7"), ("docs/a (2).txt", "8")])), &what);
        // half a letter: nobody can write that in UTF-8
        let r = good(make(&archive, &list(&[&one, &halves[0], &halves[1]]), &all), &format!("{what}: half a letter"));
        assert_eq!((r.files, r.skipped.len()), (3, 0), "{what}: half a letter");
        let second = if odd[0].1 == odd[1].1 { &format!("{} (2)", odd[1].1) } else { &odd[1].1 };
        let now = files([("readme.txt", "1"), (&odd[0].1, "d83d"), (second, "d83e")]);
        expect(&s, &archive, just(&now), &format!("{what}: half a letter"));
        // so long that nothing can be added to the name
        let folder = s.join("long");
        let p = folder.join("n".repeat(255 - name.len() + 1) + &name[1..]);
        fs::create_dir_all(&folder).unwrap();
        good(make(&p, &list(&[&one]), &all), &format!("{what}: long name"));
        good(change(&p, &u, &all), &format!("{what}: long name, update"));
        expect(&s, &p, just(&files([("readme.txt", "3"), ("readme (2).txt", "4")])), &format!("{what}: long name"));
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1, "{what}: long name: something stayed behind");
        remove_all(&folder).unwrap();
    }
    let only = list(&[&one]);
    fails(make(s.join("none/a.zip"), &only, &all), Errc::NotFound, "a folder that is not there");
    fails(make(s.join("n".repeat(260) + ".zip"), &only, &all), Errc::InvalidArgument, "a name that is too long");
    let r = make(s.join("a?.zip"), &only, &all);
    if cfg!(windows) {
        fails(r, Errc::InvalidArgument, "a name that cannot be");
    } else {
        good(r, "a name that cannot be on Windows");
    }
    if !quick() {
        file_of_unknown_size(&s, &one);
    }
}
/// Larger than 4 GB, but the folder does not know: that was written through another name of the file.
fn file_of_unknown_size(s: &Scratch, other: &Path) {
    use std::io::{Seek, SeekFrom, Write};
    let (a, b) = (s.join("unknown/a"), s.join("unknown/b"));
    save(&a, "");
    fs::hard_link(&a, &b).unwrap();
    let mut f = fs::OpenOptions::new().write(true).open(&b).unwrap();
    make_sparse(&f);
    f.seek(SeekFrom::Start(4300 << 20)).unwrap();
    f.write_all(b"end").unwrap();
    drop(f);
    let archive = s.join("large.zip");
    let r = good(make(&archive, &[a.into(), other.to_path_buf().into()], &at_level(Level::Fast)), "unknown size");
    assert!(r.skipped.is_empty(), "a file of unknown size: {:?}", r.skipped);
    let x = good(open_with(&archive, ""), "a file of unknown size");
    assert_eq!(x.entries()[0].size, (4300 << 20) + 3, "a file of unknown size");
    good(x.check(), "a file of unknown size: test");
}

#[test]
fn updates() {
    let s = Scratch::new("updates");
    let mut content = Content::new("updates");
    for k in kinds() {
        let (folder, file) = (s.join(k.name).join("in"), s.join(format!("x{}", k.name)));
        some_files(&folder, &mut content, 12, 60_000);
        good(pack(&file, &folder, &CreateOptions::default()), k.name);
        let mut want = files_in(&folder);
        for round in 0..or_long(5, 20) {
            let what = format!("{}, round {round}", k.name);
            let mut u = UpdateRequest::default();
            let any = |content: &mut Content, want: &Files| {
                (!want.is_empty()).then(|| want.keys().nth(content.rng.below(want.len())).unwrap().clone())
            };
            for i in 0..content.rng.below(3) {
                let mut name = format!("new/ä{}.txt", content.rng.below(9));
                if content.rng.one_in(3) {
                    name = any(&mut content, &want).unwrap_or(name);
                }
                if u.add.iter().any(|i| i.archive_path == name) {
                    continue;
                }
                let size = content.rng.below(50_000);
                let data = content.any(size);
                let source = s.join(format!("add {i}"));
                save(&source, &data);
                u.add.push(input(source, &name));
                want.insert(name, data);
            }
            let added = |name: &str| u.add.iter().any(|i| i.archive_path == name);
            if content.rng.one_in(2)
                && let Some(gone) = any(&mut content, &want)
                && !added(&gone)
            {
                want.remove(&gone);
                u.remove.push(gone);
            }
            if round == 2 {
                want.retain(|name, _| !name.starts_with("docs/") || added(name));
                u.remove.push("docs".into());
            }
            if k.format == Format::Zip && content.rng.one_in(3) {
                u.comment = Some(format!("Nummer {round} für dich"));
            }
            good(change(&file, &u, &CreateOptions::default()), &what);
            let a = expect(&s, &file, of(&want, k.format), &what);
            if let Some(comment) = u.comment {
                assert_eq!(a.info().comment, comment, "{what}");
            }
        }
    }
}

/// Archives that cannot be changed stay as they are.
#[test]
fn unchangeable_archives() {
    let s = Scratch::new("fixed");
    let a = [member("a.txt", "content")];
    let tar_of = |name| tar(&[entry(name, "content")]);
    let fixed = [
        ("front.zip", Zip { front: b"MZ program".into(), ..Default::default() }.make(&a)),
        ("behind.zip", Zip { behind: b"something".into(), ..Default::default() }.make(&a)),
        ("more.tar", [tar_of("a.txt"), tar_of("b.txt")].concat()),
        ("part.tar.001", tar_of("a.txt")),
        ("notes.txt.gz", gzip("content")),
        ("cut.tar", tar(&[entry("a.txt", "content"), entry("b.txt", "content")])[..1500].to_vec()),
    ];
    save(s.join("one.txt"), "content");
    for (name, bytes) in fixed {
        let p = s.join("fixed").join(name);
        save(&p, &bytes);
        let can = good(open_with(&p, ""), name).info().can_change;
        assert!(!can || name == "more.tar", "{name}: says that it can be changed"); // that shows when it is copied
        let u = UpdateRequest { add: vec![s.join("one.txt").into()], ..Default::default() };
        fails(change(&p, &u, &CreateOptions::default()), Errc::Unsupported, name);
        assert!(load(&p) == bytes, "{name} is not the same any more");
    }
}

/// What others have made stays as it is: names that Windows does not take or that only differ in case, links, modes. A new
/// file takes the place of the one with exactly its name.
#[test]
fn changing_archives_of_others() {
    let s = Scratch::new("others");
    let data = "content";
    save(s.join("one.txt"), data);
    let mut u = UpdateRequest { add: vec![input(s.join("one.txt"), "case")], ..Default::default() };
    let names = if cfg!(windows) { ["12_30", "12_30 (2)", "case (2)"] } else { ["12:30", "12?30", "case"] };
    let want = files([(names[0], "1"), (names[1], "2"), ("Case", "3"), (names[2], data)]);
    let unix = |name, data, outside| Member { outside, ..member(name, data) };
    let members =
        [unix("12:30", "1", 0x81ed_8020), unix("12?30", "2", 0x81a4_8020), member("Case", "3"), member("case", "4")];
    let archive = s.join("others.zip");
    save(&archive, zip(&members));
    good(change(&archive, &u, &CreateOptions::default()), "a ZIP file of others");
    expect(&s, &archive, just(&want), "a ZIP file of others");
    let now = load(&archive);
    assert!(contains(&now, "12:30") && contains(&now, "12?30"), "a ZIP file of others: names");

    let archive = s.join("others.7z");
    save(&archive, seven_zip(&members));
    good(change(&archive, &u, &at_level(Level::Store)), "a 7z archive of others");
    expect(&s, &archive, just(&want), "a 7z archive of others");
    let (now, wide) = (load(&archive), "12:30".encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>());
    assert!(contains(&now, wide), "a 7z archive of others: names");
    assert!(contains(&now, 0x81ed_8020u32.to_le_bytes()) || !with_7zip(), "a 7z archive of others: modes");

    let for_all = tar_part(&[special(b'g', "g", pax(&[("comment", "for all")]))]);
    let kept = tar_part(&[
        special(b'5', "./", ""),
        entry("12:30", "1"),
        entry("12?30", "2"),
        entry("Case", "3"),
        link(b'2', "back\\slash", "..\\up"),
        entry("needed", "old"),
        link(b'1', "hard", "needed"),
        entry("needed", "new"),
    ]);
    // a header that counts for all entries stays even if the one behind it goes
    let archive = s.join("others.tar");
    let (x, rest) = (tar_part(&[entry("x", "4")]), tar(&[entry("case", "4"), entry("x", "5"), entry("x", "6")]));
    save(&archive, [&for_all[..], &x, &kept, &rest].concat());
    u.remove.push("x".into());
    good(change(&archive, &u, &CreateOptions::default()), "a TAR archive of others");
    let mut all = want;
    all.extend(files([("needed", "new"), ("hard", "old")]));
    let refused = add_links(&mut all, &[("back\\slash", "..\\up")]);
    expect(&s, &archive, Expected { refused, ..just(&all) }, "a TAR archive of others");
    let before = load(&archive);
    assert!(before.starts_with(&[&for_all[..], &kept].concat()), "a TAR archive of others is not the same");
    let mut gone = UpdateRequest { remove: vec!["needed".into()], ..Default::default() };
    fails(change(&archive, &gone, &CreateOptions::default()), Errc::Unsupported, "a file with another name");
    assert!(load(&archive) == before, "a file with another name: the archive was changed");
    gone.remove.push("hard".into());
    good(change(&archive, &gone, &CreateOptions::default()), "a file with all its names");

    // two headers that count for all entries must not get in front of the same one
    let gone = UpdateRequest { remove: vec!["x".into()], ..Default::default() };
    let for_one = tar_part(&[special(b'x', "x", pax(&[("comment", "for one")]))]);
    let end = tar(&[entry("stays", "5")]);
    let two = [&for_all[..], &x, &for_one, &for_all, &end].concat();
    save(&archive, &two);
    fails(change(&archive, &gone, &CreateOptions::default()), Errc::Unsupported, "two headers for all");
    assert!(load(&archive) == two, "two headers for all: the archive was changed");
    // what is said about one goes with it
    let x = tar_part(&[special(b'L', "././@LongLink", "x\0"), entry("another name", "4")]);
    save(&archive, [&for_all[..], &x, &for_one, &end].concat());
    good(change(&archive, &gone, &CreateOptions::default()), "headers for one");
    assert!(load(&archive) == [&for_all[..], &for_one, &end].concat(), "headers for one: something else has gone");
}
/// Files can be called "." or nothing at all in an archive, and Furl shows them as "unnamed". Whoever puts a file of that name into the archive replaces the one that is really called that, and no other
/// one, in whatever order they come and also when they are changed a second time.
#[test]
fn replacing_a_file_that_is_called_unnamed() {
    let s = Scratch::new("unnamed");
    let (options, stop) = (at_level(Level::Store), StopToken::new());
    let contents = |archive: &Path| -> Vec<String> {
        let a = open(archive, "", &stop).unwrap();
        let read = |i: usize| String::from_utf8(a.read(i as u32, 100).unwrap()).unwrap();
        let mut all: Vec<String> = (0..a.entries().len()).map(read).collect();
        all.sort_unstable();
        all
    };
    let names = ["unnamed", ".", "unnamed (2)", ""];
    let orders = [[0, 1, 2, 3], [1, 0, 2, 3], [1, 2, 0, 3], [3, 1, 2, 0], [2, 3, 0, 1], [3, 2, 1, 0]];
    for (kind, extension) in ["zip", "7z", "tar"].iter().enumerate() {
        for order in orders {
            let what = format!("{extension} {order:?}");
            // the library leaves out what has no name at all in a TAR archive
            let all: Vec<&str> = order.iter().map(|&i| names[i]).filter(|x| kind != 2 || !x.is_empty()).collect();
            let old = |name: &str| format!("old {name:?}");
            let members: Vec<Member> = all.iter().map(|x| member(x, old(x))).collect();
            let entries: Vec<TarMember> = all.iter().map(|x| entry(x, old(x))).collect();
            let archive = s.join(format!("a.{extension}"));
            save(&archive, [zip(&members), seven_zip(&members), tar(&entries)][kind].as_slice());
            let mut want: Vec<String> = all.iter().map(|x| old(x)).collect();
            want.sort_unstable();
            assert_eq!(contents(&archive), want, "{what}: before");
            for (file, name) in [("other", "other"), ("1", "unnamed"), ("2", "unnamed (2)"), ("3", "unnamed")] {
                save(s.join(file), format!("new {file}"));
                let u = UpdateRequest { add: vec![input(s.join(file), name)], ..Default::default() };
                good(change(&archive, &u, &options), &what);
                let gone = if file == "3" { "new 1".into() } else { old(name) };
                want.retain(|x| *x != gone);
                want.push(format!("new {file}"));
                want.sort_unstable();
                assert_eq!(contents(&archive), want, "{what}: after {file}");
            }
        }
    }
}
/// What the library makes of some entries depends on those in front of them. When one of these goes, all others are what they were, or nothing has been changed.
#[test]
fn entries_that_mean_something_else_without_others() {
    let s = Scratch::new("meaning");
    let archive = s.join("a.tar");
    save(s.join("more.txt"), "more");
    let update = |bytes: &[u8], gone: &str, want: &[(&str, &[u8])], what: &str| -> bool {
        save(&archive, bytes);
        let u = UpdateRequest {
            add: vec![input(s.join("more.txt"), "more.txt")],
            remove: vec![gone.into()],
            ..Default::default()
        };
        match change(&archive, &u, &CreateOptions::default()) {
            Ok(_) => {
                expect(&s, &archive, just(&files([&[("more.txt", &b"more"[..])], want].concat())), what);
                true
            }
            Err(e) => {
                assert_eq!(e.code, Errc::Unsupported, "{what}: {e}");
                assert!(load(&archive) == bytes, "{what}: the archive was changed");
                false
            }
        }
    };
    let notes = |all: &[(&str, &str)]| special(b'x', "notes", pax(all));
    let of_all = || special(b'g', "g", pax(&[("comment", "for all")]));

    // The way GNU tar writes a file with holes: where its parts belong stands in front of them.
    let mut parts = b"2\n0\n5\n1000000\n3\n".to_vec();
    parts.resize(512, 0);
    parts.extend(b"beginend");
    let mut disk = b"begin".to_vec();
    disk.resize(1_000_000, 0);
    disk.extend(b"end");
    let told = [
        ("GNU.sparse.major", "1"),
        ("GNU.sparse.minor", "0"),
        ("GNU.sparse.name", "disk.img"),
        ("GNU.sparse.realsize", "1000003"),
    ];
    for first in [vec![entry("a", "old")], vec![special(b'5', "folder/", ""), entry("a", "old")]] {
        let disk_and_new =
            [notes(&told), entry("GNUSparseFile.1/disk.img", &parts), entry("a", "new"), entry("b", "2")];
        let bytes = tar(&first.into_iter().chain(disk_and_new).collect::<Vec<_>>());
        let has_changed = update(&bytes, "b", &[("a", b"new"), ("disk.img", &disk)], "a file with holes");
        assert!(has_changed, "a file with holes: nothing can be changed any more");
    }

    // notes that only make sense because of others
    let not_a_map = "x".repeat(3000);
    let half = [notes(&[("GNU.sparse.major", "1")]), entry("c", &not_a_map)];
    let bytes = [vec![notes(&[("GNU.sparse.map", "0,5")]), entry("a", "hello"), entry("b", "2")], half.into()].concat();
    update(&tar(&bytes), "a", &[("b", b"2"), ("c", not_a_map.as_bytes())], "half of what there is to say about holes");
    // a hard link that has contents, as it may in an archive with notes
    let hard = |data: &str| TarMember { size: Some(1), data: data.into(), ..link(b'1', "hard", "b") };
    let bytes = tar(&[notes(&[("comment", "x")]), entry("a", "1"), entry("b", "\0"), hard("\0"), entry("c", "3")]);
    update(&bytes, "a", &[("b", b"\0"), ("hard", b"\0"), ("c", b"3")], "a link with contents");
    // and one that has none, but says so
    let map = [&b"00000000000\0"[..], b"00000000005\0", &[0; 73], b"00000000005\0"].concat();
    let holes = TarMember { map, ..special(b'S', "a", "12345") };
    let bytes = tar(&[of_all(), entry("b", "2"), holes, hard(""), entry("c", "3")]);
    update(&bytes, "a", &[("b", b"2"), ("hard", b"2"), ("c", b"3")], "a link without contents");
}
/// What can be seen of an archive without its password: everything but the contents, if the `names` are not encrypted as well.
fn look_without(s: &Scratch, path: &Path, password: &str, want: &Files, names: bool, what: &str) {
    let what = &format!("{what}: a look inside");
    let a = look_into(path, "", &never());
    if !names {
        fails(a, Errc::PasswordRequired, what);
        return;
    }
    let (a, open) = (good(a, what), good(look_into(path, password, &never()), what));
    assert_eq!((a.info().locked, a.info().encrypted), (true, true), "{what}");
    assert_eq!((open.info().locked, open.info().encrypted), (false, true), "{what}");
    let list =
        |a: &dyn Archive| -> Vec<(String, u64)> { a.entries().iter().map(|e| (e.path.clone(), e.size)).collect() };
    assert_eq!(list(&*a), list(&*open), "{what}: every file has the same place in the list");
    let files = a.entries().iter().filter(|e| !e.is_folder());
    let sizes: std::collections::BTreeMap<_, _> = files.map(|e| (e.path.clone(), e.size as usize)).collect();
    assert_eq!(sizes, want.iter().map(|(name, data)| (name.clone(), data.len())).collect(), "{what}");
    let to = s.fresh();
    fails(a.extract_all(&to), Errc::PasswordRequired, what);
    fails(a.check(), Errc::PasswordRequired, what);
    fails(a.whole(0), Errc::PasswordRequired, what);
    assert!(files_in(&to).is_empty(), "{what}: something came out");
}

#[test]
fn passwords() {
    let s = Scratch::new("secrets");
    let mut content = Content::new("secrets");
    let folder = s.join("in");
    some_files(&folder, &mut content, 12, 200_000);
    let want = files_in(&folder);
    save(s.join("more.txt"), "something more");
    for name in ["a.zip", "a.7z"] {
        let format = format_of(Path::new(name)).unwrap();
        if format == Format::SevenZip && !with_7zip() {
            continue; // the library of Windows cannot open these
        }
        for password in ["secret", "Straße 日本 🙂", " "] {
            for level in [Level::Balanced, Level::Store] {
                let options = CreateOptions { password: password.into(), level, ..Default::default() };
                let archive = s.join(name);
                let what = format!("{name}, {level:?}, \"{password}\"");
                good(pack(&archive, &folder, &options), &what);
                fails(open_with(&archive, ""), Errc::PasswordRequired, &format!("{what}: without the password"));
                look_without(&s, &archive, password, &want, format == Format::Zip, &what);
                fails(open_with(&archive, "wrong"), Errc::WrongPassword, &format!("{what}: with a wrong password"));
                let a = expect(&s, &archive, Expected { password, ..of(&want, format) }, &what);
                assert!(a.info().encrypted, "{what}: it does not say that it is encrypted");
                drop(a);
                let bytes = load(&archive);
                for data in want.values().filter(|d| d.len() > 64 && d.iter().any(|&b| b != 0)) {
                    assert!(!contains(&bytes, &data[..48]), "{what}: contents can be seen");
                }
                // what is added is encrypted as well, and what is there stays
                let u = UpdateRequest { add: vec![s.join("more.txt").into()], ..Default::default() };
                good(change(&archive, &u, &options), &format!("{what}: add"));
                let mut more = want.clone();
                more.insert("more.txt".into(), "something more".into());
                expect(&s, &archive, Expected { password, ..of(&more, format) }, &format!("{what}, after adding"));
                assert!(!contains(&load(&archive), "something more"), "{what}: what was added is not encrypted");
            }
        }
    }
    for k in kinds().filter(|k| !find_format(k.format).unwrap().passwords) {
        let options = CreateOptions { password: "secret".into(), ..Default::default() };
        fails(pack(s.join(k.name), &folder, &options), Errc::InvalidArgument, k.name);
        assert!(!s.join(k.name).exists(), "{} with a password left something behind", k.name);
    }
}

// ---- made by hand

fn zip_members(large: &[u8]) -> (Vec<Member>, Files) {
    let sevens = [7u8; 5000];
    let members = vec![
        member("notes.txt", "some notes"),
        member("folder/", ""),
        member("folder/größe.txt", large),
        member("folder/empty", ""),
        member("日本/x.bin", sevens),
    ];
    let files = members.iter().filter(|m| m.name != b"folder/");
    let files = files.map(|m| (String::from_utf8(m.name.clone()).unwrap(), m.data.clone())).collect();
    (members, files)
}
#[test]
fn zip_files_of_all_kinds() {
    let s = Scratch::new("zip");
    let large = Content::new("zip").make(Kind::Text, 700_000);
    let (members, want) = zip_members(&large);
    let p = s.join("a.zip");
    for n in 0..96 {
        let bit = |b: usize| n >> b & 1 != 0;
        let behind: &[u8] = [&b""[..], b"\r\n", b"PK\x05\x06"][n / 32];
        let (front, comment) = (if bit(0) { "MZ not really a program" } else { "" }, bit(1).then_some("a comment"));
        let z = Zip {
            front: front.into(),
            behind: behind.into(),
            comment: comment.unwrap_or("").into(),
            front_unknown: bit(2),
            sizes_behind: bit(3),
            large: bit(4),
            count: None,
        };
        let what = format!(
            "ZIP behind {front:?} (unknown: {}), in front of {behind:?}, comment {comment:?}, sizes behind: {}, large: {}",
            z.front_unknown, z.sizes_behind, z.large
        );
        save(&p, z.make(&members));
        let a = expect(&s, &p, Expected { sound: behind.is_empty(), ..of(&want, Format::Zip) }, &what);
        assert_eq!(a.info().comment, comment.unwrap_or(""), "{what}");
        assert_eq!(a.info().can_change, front.is_empty() && behind.is_empty(), "{what}: can_change");
        assert_eq!(a.info().folders, 1, "{what}: folders");
        assert_ne!(a.entries()[0].modified, 0, "{what}: time");
    }
    // more files than the number in the archive can count to
    let many: Vec<Member> = (0..66_000).map(|i| member(format!("{}/{i}", i % 100), i.to_string())).collect();
    save(&p, zip(&many));
    let a = good(open_with(&p, ""), "66,000 files");
    assert_eq!(a.info().files, 66_000);
    good(a.check(), "66,000 files: test");
}
#[test]
fn zip_files_with_peculiarities() {
    let s = Scratch::new("zip2");
    let large = Content::new("zip2").make(Kind::Text, 700_000);
    let p = s.join("a.zip");
    // names in the character set of the command line, and what a newer program added
    let old_name = b"\x84\x94\x81.txt";
    let old = |name: &[u8], data| Member { flags: 0, ..member(name, data) };
    let newer = "ż.txt".as_bytes();
    let extra = [&number(0x7075, 2)[..], &number(5 + newer.len() as u64, 2), &[1]].concat();
    let extra = [extra, archive::other::crc32(0, b"z.txt").to_le_bytes().to_vec(), newer.to_vec()].concat();
    // UTF-8 although nothing says so
    let euro = old("€.txt".as_bytes(), "3");
    let z = Member { extra, ..old(b"z.txt", "4") };
    // the better name is empty
    let nothing = [&number(0x7075, 2)[..], &number(5, 2), &[1]].concat();
    let nothing = [nothing, archive::other::crc32(0, "ü.txt".as_bytes()).to_le_bytes().to_vec()].concat();
    let u = Member { extra: nothing, ..old("ü.txt".as_bytes(), "5") };
    save(&p, zip(&[old(old_name, "1"), old(b"plain.txt", "2"), euro, z, u]));
    let mut want = files([(&in_old_letters(old_name)[..], "1"), ("plain.txt", "2"), ("€.txt", "3"), ("ż.txt", "4")]);
    want.insert("ü.txt".into(), "5".into());
    expect(&s, &p, just(&want), "names of all ages");
    // folders and links of other systems
    let of_unix = |name, data, mode: u32| Member { outside: mode << 16, made_by: 3, ..member(name, data) };
    let dir = Member { outside: 0x10, ..member("dir", "") };
    let (unix, link) = (of_unix("unix", "", 0o040755), of_unix("link", "target", 0o120777));
    save(&p, zip(&[dir, unix, link, of_unix("file", "x", 0o100644)]));
    let mut want = files([("file", "x")]);
    let refused = add_links(&mut want, &[("link", "target")]);
    let a = expect(&s, &p, Expected { refused, ..just(&want) }, "folders and links");
    assert_eq!(a.info().folders, 2, "folders without a slash");
    drop(a);
    // the two places that tell about a file contradict each other
    let (a, b) = (member("a.txt", "1"), member("b.txt", "2"));
    save(&p, zip(&[a.clone(), Member { name_in_front: Some(b"c.txt".into()), ..b.clone() }]));
    let x = good(open_with(&p, ""), "contradiction");
    fails(x.check(), Errc::Corrupt, "contradiction: test");
    let (have, complaint) = salvage(&s, &*x);
    assert!(!complaint, "contradiction: extract");
    same_files(&have, &files([("a.txt", "1"), ("b.txt", "2")]), "contradiction");
    drop(x);
    // a size that has become zero
    let mut emptied = Zip { sizes_behind: true, ..Default::default() }.make(&[a.clone(), b.clone()]);
    let at = emptied.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap() + 24;
    emptied[at..at + 4].fill(0);
    save(&p, emptied);
    let x = good(open_with(&p, ""), "a size that has become zero");
    fails(x.check(), Errc::Corrupt, "a size that has become zero: test");
    let (have, complaint) = salvage(&s, &*x);
    assert!(complaint, "a size that has become zero: not a word");
    same_files(&have, &files([("a.txt", "1")]), "a size that has become zero");
    drop(x);
    // one that lies nowhere: whoever unpacks it passes over it without a word
    for place in [1 << 63, 1 << 40] {
        let what = format!("an entry that lies at {place}");
        let nowhere = Member { at: Some(place), ..member("nowhere.txt", "?") };
        save(&p, Zip { large: true, ..Default::default() }.make(&[a.clone(), nowhere, b.clone()]));
        // newer versions of libarchive refuse all of it, which is as good
        let x = match open_with(&p, "") {
            Err(e) if e.code == Errc::Corrupt => continue,
            x => good(x, &what),
        };
        assert!(x.check().is_err(), "{what}: test");
        let to = s.fresh();
        if let Ok(r) = x.extract_all(&to) {
            assert_eq!(r.skipped.len() + files_in(&to).len(), 3, "{what}: {:?}", r.skipped);
        }
    }
    // two entries that share their data, as in archives that are made to blow up
    save(&p, zip(&[member("a.txt", &large), Member { at: Some(0), ..member("b.txt", &large) }]));
    if let Ok(x) = open_with(&p, "") {
        _ = x.check();
        for (name, data) in salvage(&s, &*x).0 {
            assert!(data == large, "shared data: {name} is wrong");
        }
    }
    // methods nobody knows
    save(&p, zip(&[a, Member { method: 77, ..b }]));
    let x = good(open_with(&p, ""), "unknown method");
    assert!(x.check().is_err(), "unknown method: test");
    let to = s.fresh();
    let r = good(x.extract_all(&to), "unknown method: extract");
    assert_eq!(r.skipped.iter().map(|s| s.reason.code).collect::<Vec<_>>(), [Errc::Unsupported]);
    same_files(&files_in(&to), &files([("a.txt", "1")]), "unknown method");
}
/// What is there can still be had.
#[test]
fn zip_files_without_directory() {
    let s = Scratch::new("zip3");
    let large = Content::new("zip3").make(Kind::Text, 700_000);
    let (members, want) = zip_members(&large);
    let whole = zip(&members);
    let directory = whole.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    for size in [whole.len() - 5, whole.len() - 100, directory] {
        let what = format!("ZIP without its last {} bytes", whole.len() - size);
        save(s.join("a.zip"), &whole[..size]);
        let a = good(open_with(s.join("a.zip"), ""), &what);
        assert!(a.info().damaged, "{what}: says nothing about it");
        fails(a.check(), Errc::Corrupt, &format!("{what}: test"));
        let to = s.fresh();
        fails(a.extract_all(&to), Errc::Corrupt, &format!("{what}: extract"));
        same_files(&files_in(&to), &want, &what);
    }
}

/// Of many files with the very same name the last one counts. Finding it must not take longer the more there are of them.
#[test]
fn a_hundred_thousand_versions_of_a_file() {
    const MANY: usize = 100_000;
    let s = Scratch::new("versions");
    let data = |i: usize| i.to_string();
    let in_tar = tar(&(0..MANY).map(|i| entry("a.txt", data(i))).collect::<Vec<_>>());
    save(s.join("a.zip"), zip(&(0..MANY).map(|i| member("a.txt", data(i))).collect::<Vec<_>>()));
    save(s.join("a.tar.gz"), gzip(&in_tar));
    for name in ["a.zip", "a.tar.gz"] {
        in_time(Duration::from_secs(4), &format!("{name}: opening it"), || {
            let begin = Instant::now();
            good(open_with(s.join(name), ""), name);
            begin.elapsed()
        });
        let a = good(open_with(s.join(name), ""), name);
        assert_eq!(a.entries().len(), 1, "{name}");
        assert_eq!(good(a.whole(0), name), data(MANY - 1).as_bytes(), "{name}: not the last one");
    }
}

/// People see what can be read of such a name. It has to stay the same when an update leaves something out in front of the file, and a file that is really called like that is another one.
#[test]
fn names_that_nobody_can_read() {
    let s = Scratch::new("unreadable");
    let unreadable = |letter: u8, data: &str| {
        let name = [b"10 path=", &[letter][..], b"\n"].concat();
        [special(b'x', "x", name), entry("x", data)]
    };
    let twice = [entry("a.txt", "old"), entry("a.txt", "new")];
    let file = s.join("a.tar");
    save(&file, tar(&[&twice[..], &unreadable(0x84, "one"), &unreadable(0x85, "two")].concat()));
    let there = || -> Files {
        let a = good(open_with(&file, ""), "open");
        a.entries().iter().enumerate().map(|(i, e)| (e.path.clone(), good(a.whole(i), &e.path))).collect()
    };
    let mut want = there();
    assert_eq!(want.len(), 3, "{:?}", want.keys());
    save(s.join("more.txt"), "more");
    let u = UpdateRequest { add: vec![input(s.join("more.txt"), "more.txt")], ..Default::default() };
    good(change(&file, &u, &CreateOptions::default()), "update");
    want.insert("more.txt".into(), "more".into());
    same_files(&there(), &want, "after an update");
    if cfg!(windows) {
        return; // Windows can read every name
    }
    let shown: Vec<&String> = want.keys().filter(|x| !x.ends_with(".txt")).collect();
    assert!(shown.len() == 2 && shown.iter().all(|x| x.contains('\u{fffd}')), "{shown:?}");
    let real: Vec<TarMember> = shown.iter().map(|x| entry(x, format!("really called {x}"))).collect();
    let others = [unreadable(0x84, "one"), unreadable(0x85, "two")].concat();
    for all in [[&real[..], &others].concat(), [&others[..], &real].concat()] {
        save(&file, tar(&all));
        let mut want = there();
        assert_eq!(want.len(), 4, "{:?}", want.keys());
        good(change(&file, &u, &CreateOptions::default()), "update");
        want.insert("more.txt".into(), "more".into());
        same_files(&there(), &want, "with files that are really called like that");
    }
}

#[test]
fn hostile_names() {
    let s = Scratch::new("names");
    // and what is on the disk afterwards
    let cases = [
        ("../evil.txt", "__/evil.txt"),
        ("a/../../evil2.txt", "a/__/__/evil2.txt"),
        ("/absolute.txt", "absolute.txt"),
        ("C:/drive.txt", "C_/drive.txt"),
        ("C:relative.txt", "C_relative.txt"),
        ("//server/share/x.txt", "server/share/x.txt"),
        ("./here.txt", "here.txt"),
        ("double//slash.txt", "double/slash.txt"),
        ("stream.txt:hidden", "stream.txt_hidden"),
        ("nul", "nul_"),
        ("con.txt", con_txt()),
        ("COM1.log/x", if con_txt() == "con.txt" { "COM1.log/x" } else { "COM1_.log/x" }),
        ("dots...", "dots.._"),
        ("space ", "space_"),
        ("line\nbreak", "line_break"),
        ("all<>|?*\"", "all______"),
        ("case.txt", "case.txt"),
        ("CASE.txt", "CASE (2).txt"),
        ("twice/file", "twice/file"),
        ("both", "both (2)"),
        ("both/inside", "both/inside"),
        // different here, but not for Windows
        ("12:30", "12_30"),
        ("12?30", "12_30 (2)"),
        ("12_30", "12_30 (3)"),
        ("dot.", "dot_"),
        ("dot_", "dot_ (2)"),
        ("nul_", "nul_ (2)"),
        ("gap /x", "gap_/x"),
        ("gap_/x", "gap_/x (2)"),
    ];
    let mut names: Vec<(&str, String)> = cases.iter().enumerate().map(|(i, c)| (c.0, i.to_string())).collect();
    // elsewhere only what leads out of the folder gets another name, or what is in the way of a folder
    let changes = |name: &str| cfg!(windows) || name == "both" || name.split('/').any(|x| matches!(x, "" | "." | ".."));
    let after = |c: &(&str, &str)| if changes(c.0) { c.1 } else { c.0 }.to_string();
    let mut want: Files = cases.iter().enumerate().map(|(i, c)| (after(c), i.to_string().into())).collect();
    // the last one with the very same name counts
    names.push(("twice/file", "last".into()));
    want.insert("twice/file".into(), "last".into());
    let in_tar = tar(&names.iter().map(|(name, data)| entry(name, data)).collect::<Vec<_>>());
    save(s.join("a.zip"), zip(&names.iter().map(|(name, data)| member(name, data)).collect::<Vec<_>>()));
    save(s.join("a.tar"), &in_tar);
    save(s.join("a.tar.gz"), gzip(&in_tar));
    let all: Vec<(&str, &[u8])> = names.iter().map(|(name, data)| (*name, data.as_bytes())).collect();
    save(s.join("a.zpaq"), zpaq::one_version(&all));
    save(s.join("older.zpaq"), zpaq::one_by_one(&all));
    for name in ["a.zip", "a.tar", "a.tar.gz", "a.zpaq", "older.zpaq"] {
        let a = good(open_with(s.join(name), ""), name);
        for e in a.entries() {
            let fine = !e.path.is_empty()
                && !e.path.contains(['\\', ':', '*', '?', '"', '<', '>', '|'])
                && e.path.split('/').all(|part| !part.is_empty() && part != "..");
            assert!(fine, "{name}: {} is listed", e.path);
        }
        let outside = s.fresh();
        let to = outside.join("in/here");
        let r = good(a.extract_all(&to), name);
        assert!(r.skipped.is_empty(), "{name}: {:?}", r.skipped);
        same_files(&files_in(&to), &want, name);
        assert_eq!(files_in(&outside).len(), want.len(), "{name}: something was written elsewhere");
    }
    assert!(!Path::new("C:/drive.txt").exists() && !Path::new("relative.txt").exists(), "written elsewhere");
    // a backslash separates in ZIP files, but in TAR archives it is just a letter
    save(s.join("b.zip"), zip(&[member("a\\b.txt", "1"), member("..\\up.txt", "2")]));
    let want = files([("a/b.txt", "1"), ("__/up.txt", "2")]);
    expect(&s, &s.join("b.zip"), just(&want), "backslashes in ZIP");
    save(s.join("b.tar"), tar(&[entry("a\\b.txt", "1"), entry("..\\up.txt", "2")]));
    let want = files(if cfg!(windows) {
        [("a_b.txt", "1"), (".._up.txt", "2")]
    } else {
        [("a\\b.txt", "1"), ("..\\up.txt", "2")]
    });
    expect(&s, &s.join("b.tar"), just(&want), "backslashes in TAR");
    // A short name can stand for thousands of folders. Their paths together would take gigabytes.
    let deep: Vec<Member> = (0..40).map(|i| member(i.to_string() + &"/a".repeat(15_000), "1")).collect();
    save(s.join("deep.zip"), zip(&deep));
    assert_eq!(good(open_with(s.join("deep.zip"), ""), "deep folders").info().files, 40);
    // names that are too long, or none at all
    save(s.join("c.zip"), zip(&[member("x".repeat(40_000), "1"), member("", "2"), member("ok", "3")]));
    let have = salvage(&s, &*good(open_with(s.join("c.zip"), ""), "endless name")).0;
    assert_eq!(have.get("ok"), Some(&b"3".to_vec()), "endless name: the others are extracted");
}
/// A test names everything that is not in order, each once, and counts the rest. In a ZIP file that can be a folder as well.
#[test]
fn a_test_names_all_that_is_damaged() {
    let s = Scratch::new("names-all");
    let names = ["a folder/", "a folder/one", "good", "three", "two"];
    let sound = zip(&names.map(|name| member(name, if name.ends_with('/') { "" } else { name })));
    // the name of the folder in front of it, and the contents of two files
    let mut bad = sound.clone();
    for (what, skip) in [("a folder/", 0), ("a folder/one", 12), ("two", 3)] {
        let at = sound.windows(what.len()).position(|x| x == what.as_bytes()).unwrap();
        bad[at + skip] ^= 1;
    }
    save(s.join("a.zip"), &bad);
    let a = good(open_with(s.join("a.zip"), ""), "open");
    let r = good(a.test(NO_PROGRESS, &never()), "test");
    let named: Vec<_> = r.skipped.iter().map(|x| x.path.to_string_lossy().into_owned()).collect();
    assert_eq!(named, ["a folder", "a folder/one", "two"]);
    assert_eq!((r.files, r.bytes_in), (2, 9), "the good ones");
    // one that is damaged says so with everything that asks whether all is good
    assert_eq!(a.check().unwrap_err().code, Errc::Corrupt);
}
/// The library reads encrypted ZIP files from front to back, and may not come past a file that is damaged. All others come out all the same, and the password is still the right one, also if the first
/// file is the damaged one.
#[test]
fn damaged_zip_files_with_a_password() {
    let (s, mut c) = (Scratch::new("damaged secrets"), Content::new("damaged secrets"));
    let folder = s.join("in");
    for i in 0..12 {
        let kind = if i % 4 == 3 { Kind::Random } else { Kind::Text };
        let size = 3000 + c.rng.below(20_000);
        save(folder.join(format!("{i:02}")), c.make(kind, size));
    }
    let want = files_in(&folder);
    let path = s.join("a.zip");
    let options = CreateOptions { password: "secret".into(), ..Default::default() };
    good(pack(&path, &folder, &options), "create");
    let sound = load(&path);
    // where the entries begin, and the directory behind them
    let heads: Vec<usize> = (0..sound.len() - 4).filter(|&at| sound[at..].starts_with(b"PK\x03\x04")).collect();
    let end = (0..sound.len() - 4).find(|&at| sound[at..].starts_with(b"PK\x01\x02")).unwrap();
    assert_eq!(heads.len(), 12);
    let name_at = |head: usize| String::from_utf8(sound[head + 30..head + 32].to_vec()).unwrap();
    let begin_of = |head: usize| {
        let size = |at: usize| usize::from(sound[head + at]) | usize::from(sound[head + at + 1]) << 8;
        head + 30 + size(26) + size(28)
    };
    let mut places: Vec<(String, Range<usize>)> = Vec::new();
    for k in [0, 1, 6, 11] {
        let (head, next) = (heads[k], heads.get(k + 1).copied().unwrap_or(end));
        let begin = begin_of(head);
        for (what, at) in [
            ("the mark in front", head),
            ("the size of the name", head + 27),
            ("the salt", begin + 3),
            ("the first bytes", begin + 20),
            ("the middle", (begin + next) / 2),
            ("the end", next - 5),
        ] {
            places.push((format!("{what} of file {k}"), at..at + 1));
        }
    }
    places.extend((0..20).map(|_| c.rng.below(end - 4096)).map(|at| (format!("4 KB from {at} on"), at..at + 4096)));
    for (what, place) in places {
        let mut bad = sound.clone();
        bad[place.clone()].iter_mut().for_each(|b| *b ^= 0x5a);
        save(&path, &bad);
        let lost: Vec<String> = (0..12)
            .filter(|&k| place.start < heads.get(k + 1).copied().unwrap_or(end) && heads[k] < place.end)
            .map(|k| name_at(heads[k]))
            .collect();
        fails(open_with(&path, "wrong"), Errc::WrongPassword, &format!("{what}: with a wrong password"));
        let (a, to) = (good(open_with(&path, "secret"), &what), s.fresh());
        let r = good(a.extract_all(&to), &what);
        let there = files_in(&to);
        for (name, data) in &want {
            match there.get(name) {
                Some(is) => assert!(is == data, "{what}: {name} has other contents"),
                None => assert!(lost.contains(name), "{what}: {name} has not come out, and only {lost:?} are damaged"),
            }
        }
        assert_eq!(there.len() + r.skipped.len(), 12, "{what}: {:?}", r.skipped);
        // whoever wants a single one gets it as well
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| !lost.contains(&e.path)) {
            assert!(good(a.whole(i), &format!("{what}: {}", e.path)) == want[&e.path], "{what}: {}", e.path);
        }
        remove_all(&to).unwrap();
    }
}
/// The same for 7z archives. There the smallest file tells whether the password is right, and if that is damaged, or lies behind the damage in the same block, others do.
#[test]
fn damaged_7z_files_with_a_password() {
    if !with_7zip() {
        return println!("the library of the system cannot open these");
    }
    let (s, mut c) = (Scratch::new("damaged 7z"), Content::new("damaged 7z"));
    let folder = s.join("in");
    for i in 0..12 {
        save(folder.join(format!("{i:02}")), c.make(Kind::Text, 40_000 - 3000 * i));
    }
    let want = files_in(&folder);
    let path = s.join("a.7z");
    for level in [Level::Store, Level::Balanced] {
        good(pack(&path, &folder, &CreateOptions { password: "secret".into(), level, ..Default::default() }), "create");
        let sound = load(&path);
        // the header lies behind the contents, and its place stands in front of them
        let size = u64::from_le_bytes(sound[12..20].try_into().unwrap()) as usize;
        let mut counts = Vec::new();
        for k in 0..24 {
            let at = 32 + size * k / 24 + 5;
            let mut bad = sound.clone();
            bad[at] ^= 0x10;
            save(&path, &bad);
            let what = format!("{level:?}, byte {at} of {size}");
            fails(open_with(&path, "wrong"), Errc::WrongPassword, &format!("{what}: with a wrong password"));
            let a = match open_with(&path, "secret") {
                // nothing in there can be read
                Err(e) if level != Level::Store && e.code == Errc::WrongPassword => {
                    counts.push(0);
                    continue;
                }
                a => good(a, &what),
            };
            let to = s.fresh();
            let r = good(a.extract_all(&to), &what);
            let there = files_in(&to);
            assert!(there.iter().all(|(name, data)| want[name] == *data), "{what}: other contents");
            assert_eq!(there.len() + r.skipped.len(), 12, "{what}: {:?}", r.skipped);
            // the names have the same password, so no file can have another one
            assert!(r.skipped.iter().all(|x| x.reason.detail != DAMAGED_OR_LOCKED), "{what}: {:?}", r.skipped);
            counts.push(there.len());
            remove_all(&to).unwrap();
        }
        match level {
            // every file is packed by itself
            Level::Store => assert!(counts.iter().all(|n| *n >= 11), "{counts:?}"),
            // all together: what lies in front of the damage comes out
            _ => assert!(counts.is_sorted() && counts[0] == 0 && counts[6] != 0 && counts[23] >= 10, "{counts:?}"),
        }
    }

    // Those of Furl also hide the names, so opening them says enough about the password. This one, of 7-Zip 26.06, does not: `7z a -ms=2f -mx5 -psecret`, four files in two blocks. The second one is
    // the smallest.
    let sound = load(Path::new("tests/others/names-visible-secret.7z"));
    let files_of = |a: &dyn Archive| -> Vec<bool> { (0..4).map(|i| a.whole(i).is_ok()).collect() };
    save(&path, &sound);
    let a = good(open_with(&path, "secret"), "as it is");
    assert_eq!((a.entries().len(), files_of(&*a)), (4, vec![true; 4]));
    let to = s.fresh();
    good(a.extract_all(&to), "as it is");
    drop(a);
    look_without(&s, &path, "secret", &files_in(&to), true, "7z with names that can be read");
    // the first block has 176 bytes, the second one 208
    for (at, left) in [
        (32 + 3, [false, false, true, true]),
        (32 + 100, [false, false, true, true]),
        (32 + 170, [true, false, true, true]),
        (32 + 176 + 3, [true, true, false, false]),
        (32 + 176 + 150, [true, true, true, false]),
    ] {
        let mut bad = sound.clone();
        bad[at] ^= 0x10;
        save(&path, &bad);
        fails(open_with(&path, "wrong"), Errc::WrongPassword, &format!("byte {at}: with a wrong password"));
        let there = files_of(&*good(open_with(&path, "secret"), &format!("byte {at}")));
        assert_eq!(there, left, "byte {at}");
    }
}
/// Files that are in the way get another name, which must not be that of a file yet to come.
#[test]
fn names_that_are_taken() {
    let s = Scratch::new("taken");
    save(s.join("x"), "1");
    save(s.join("y"), "2");
    for name in ["d.furl", "d.zip"] {
        let inputs = [
            input(s.join("x"), "a.txt"),
            input(s.join("y"), "a (2).txt"),
            input(s.join("x"), "b."),
            input(s.join("y"), "B_"),
        ];
        good(make(s.join(name), &inputs, &CreateOptions::default()), name);
        let to = s.fresh();
        save(to.join("a.txt"), "0");
        let options = ExtractOptions { on_conflict: Some(&|_| Conflict::Rename), ..Default::default() };
        let a = good(open_with(s.join(name), ""), name);
        let r = good(a.extract(&[], &to, &options, NO_PROGRESS, &never()), name);
        assert!(r.skipped.is_empty(), "{name}: {:?}", r.skipped);
        let last = if cfg!(windows) { "b_ (2)" } else { "b." };
        let want = [("a.txt", "0"), ("a (3).txt", "1"), ("a (2).txt", "2"), ("B_", "2"), (last, "1")];
        same_files(&files_in(&to), &files(want), name);
    }
}

#[test]
fn tar_archives() {
    let s = Scratch::new("tar");
    let mut content = Content::new("tar");
    let large = content.make(Kind::Code, 300_000);
    let p = s.join("a.tar");
    let long_name = format!("folder/{}/ä.txt", "l".repeat(180));
    save(
        &p,
        tar(&[
            entry("notes.txt", "1"),
            special(b'5', "folder/", ""),
            entry("folder/large.txt", &large),
            entry("ü.txt", "3"),
            special(b'x', "pax", pax(&[("path", &long_name), ("mtime", "1700000000.5")])),
            entry("short", "4"),
            special(b'L', "././@LongLink", format!("{long_name}2\0")),
            entry("short", "5"),
            link(b'1', "folder/again.txt", "folder/large.txt"),
            link(b'2', "soft", "notes.txt"),
            link(b'1', "lost", "not/there"),
            entry("notes.txt", "newer"),
        ]),
    );
    let mut want =
        files([("notes.txt", "newer"), ("ü.txt", "3"), (&long_name, "4"), (&(long_name.clone() + "2"), "5")]);
    want.extend(files([("folder/large.txt", &large), ("folder/again.txt", &large)]));
    let refused = 1 + add_links(&mut want, &[("soft", "notes.txt")]);
    expect(&s, &p, Expected { refused, ..of(&want, Format::Tar) }, "TAR");
    // stretches of zeros that are left out, one of them at the end
    let place = |v: u32| format!("{v:011o}\0").into_bytes();
    let map = [place(1000), place(5), place(90_000), place(0), vec![0; 49], place(90_000)].concat();
    save(&p, tar(&[TarMember { map, ..special(b'S', "holes", "12345") }, entry("next", "6")]));
    let holes = [vec![0; 1000], b"12345".to_vec(), vec![0; 88_995]].concat();
    expect(&s, &p, just(&files([("holes", holes), ("next", b"6".to_vec())])), "TAR with holes");
    // more than may wait for other threads, when there are none
    let many: Vec<TarMember> = (0..40).map(|i| entry(i.to_string(), vec![b'0' + i as u8; 1_000_000])).collect();
    save(&p, tar(&many));
    let to = s.fresh();
    let alone = ExtractOptions { threads: 1, ..Default::default() };
    let a = good(open_with(&p, ""), "TAR with one thread");
    good(a.extract(&[], &to, &alone, NO_PROGRESS, &never()), "TAR with one thread");
    let all = many.into_iter().map(|m| (String::from_utf8(m.name).unwrap(), m.data)).collect();
    same_files(&files_in(&to), &all, "TAR with one thread");
    drop(a);
    // names in the character set of the command line
    save(&p, tar(&[entry(b"\x84\x94.txt", "1"), entry("plain", "2")]));
    let want = files([(&in_old_letters(b"\x84\x94.txt")[..], "1"), ("plain", "2")]);
    expect(&s, &p, just(&want), "TAR with old names");
    // cut off in the middle: what is there can be had, and somebody hears of it
    let whole = tar(&[entry("a.txt", "1"), entry("b.txt", &large), entry("c.txt", "3")]);
    for size in [whole.len() - 1024 - 512, whole.len() - 1024 - 700, 100_000] {
        save(&p, &whole[..size]);
        let what = format!("TAR of {size} bytes");
        let (have, complaint) = salvage(&s, &*good(open_with(&p, ""), &what));
        assert!(complaint, "{what}: nobody hears that something is missing");
        assert_eq!(have.get("a.txt"), Some(&b"1".to_vec()), "{what}");
        assert!(have.get("b.txt").is_none_or(|b| *b == large), "{what}: half a file");
    }
    // a damaged header: the files before and behind it can be had
    let mut damaged = whole;
    let at = damaged.windows(5).position(|w| w == b"b.txt").unwrap();
    damaged[at] ^= 1;
    save(&p, damaged);
    let what = "TAR with a damaged header";
    let a = good(open_with(&p, ""), what);
    assert!(a.info().damaged && !a.info().can_change, "{what}: not a word");
    fails(a.check(), Errc::Corrupt, what);
    let to = s.fresh();
    fails(a.extract_all(&to), Errc::Corrupt, what);
    same_files(&files_in(&to), &files([("a.txt", "1"), ("c.txt", "3")]), what);
    drop(a);
    // sizes that cannot be
    for size in [1 << 32, (1 << 33) - 1] {
        save(&p, tar(&[entry("a.txt", "1"), TarMember { size: Some(size), ..entry("b.txt", "2") }]));
        if let Ok(a) = open_with(&p, "") {
            assert!(a.check().is_err(), "TAR with a size that cannot be: test");
            assert!(!salvage(&s, &*a).0.contains_key("b.txt"), "TAR with a size that cannot be: half a file");
        }
    }
}
/// The checksum of what is packed as a whole counts, however far behind the end of the archive it stands.
#[test]
fn damage_behind_the_end_of_tar_archives() {
    let s = Scratch::new("far");
    let random = Content::new("far").make(Kind::Random, 200_000);
    for name in ["far.tar.zst", "far.tar.xz", "far.tar.bz2", "far.tar.gz"].into_iter().filter(|name| can_be_made(name))
    {
        for size in [128 * 1024 - 1536 - 512, 128 * 1024 - 1536, 128 * 1024 - 1024, 50_000] {
            save(s.join("far.bin"), &random[..size]);
            good(make(s.join(name), &[s.join("far.bin").into()], &CreateOptions::default()), name);
            let mut b = load(s.join(name));
            let middle = b.len() / 2;
            b[middle] ^= 1;
            save(s.join(name), b);
            if let Ok(a) = open_with(s.join(name), "") {
                fails(a.check(), Errc::Corrupt, &format!("{name} of {size} bytes: test"));
            }
        }
    }
}

#[test]
fn gzip_files() {
    let s = Scratch::new("gzip");
    let data = Content::new("gzip").make(Kind::Text, 200_000);
    let all = gzip(&data);
    let and_more = [&data[..], b"more"].concat();
    let padded = |zeros| [&all[..], &vec![0; zeros]].concat();
    let cases = [
        ("notes.txt.gz", "notes.txt", all.clone(), &data[..]),
        ("flags.gz", "flags", gzip_with(&data, 2 | 4 | 8 | 16), &data),
        ("two.gz", "two", [&all[..], &gzip("more")].concat(), &and_more),
        ("padded.gz", "padded", padded(700), &data),
        ("padding between.gz", "padding between", [padded(7), gzip("more")].concat(), &and_more),
        ("empty.gz", "empty", gzip(""), b""),
        ("zeros.gz", "zeros", gzip([0; 5000]), &[0; 5000]),
        ("no ending", "no ending", all.clone(), &data),
    ];
    for (name, inside, bytes, data) in cases {
        save(s.join(name), bytes);
        let a = expect(&s, &s.join(name), of(&files([(inside, data)]), Format::Other), name);
        assert_eq!((a.info().has_checksums, &a.info().format_name[..]), (true, "GZIP"), "{name}");
    }
    // every kind of damage is noticed
    let sound = gzip("hello, hello");
    let notices = |bytes: &[u8], what: &str| {
        save(s.join("bad.gz"), bytes);
        assert!(
            open_with(s.join("bad.gz"), "").is_err() || open_with(s.join("bad.gz"), "").unwrap().check().is_err(),
            "GZIP: {what}"
        );
    };
    for i in 10..sound.len() {
        for bit in 0..8 {
            if i == 10 && bit > 2 {
                continue; // nobody uses these
            }
            let mut bad = sound.clone();
            bad[i] ^= 1 << bit;
            notices(&bad, &format!("damage in byte {i}"));
        }
    }
    notices(&sound[..sound.len() - 3], "cut");
    notices(&[&sound[..], b"x"].concat(), "garbage behind");
    notices(&[&sound[..], &sound[..20]].concat(), "second part cut");
    // a TAR archive in it, whatever it is called
    let inner = [gzip(tar(&[entry("x/y.txt", &data)])), gzip("")].concat();
    for name in ["a.tar.gz", "b.tgz", "c.bin", "d.gz"] {
        save(s.join(name), &inner);
        expect(&s, &s.join(name), of(&files([("x/y.txt", &data)]), Format::TarGz), name);
    }
}

/// The library of Windows cannot unpack these, so Furl does it itself.
#[test]
fn lz4_files() {
    let s = Scratch::new("lz4");
    let p = s.join("notes.txt.lz4");
    let is = |bytes: Vec<u8>, data: &[u8], what: &str| {
        save(&p, bytes);
        expect(&s, &p, of(&files([("notes.txt", data)]), Format::Other), what)
    };
    // from the program itself, with all checksums and with none
    let text = "one two three four, one two three four, five. ".repeat(3);
    for (hex, checks) in [
        (
            "04224d187c408a00000000000000802c000000ff056f6e652074776f20746872656520666f75722c201400015f666976652e1a00020f2e0030506976652e2021c7eb00000000000fc98534",
            true,
        ),
        (
            "04224d1860408229000000ff056f6e652074776f20746872656520666f75722c201400016f666976652e202e0044506976652e2000000000",
            false,
        ),
    ] {
        let bytes = (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect();
        let a = is(bytes, text.as_bytes(), "made by lz4");
        assert_eq!((a.info().has_checksums, &a.info().format_name[..]), (checks, "LZ4"));
    }
    let mut content = Content::new("lz4");
    let (small, large) = (content.make(Kind::Text, 3000), content.make(Kind::Mixed, 300_000));
    let zeros = vec![0; 5_000_000];
    for flags in (0..16).map(|n| n << 2) {
        for blocks in [4, 7] {
            for data in [&b""[..], b"x", &small, &large, &zeros] {
                if data.len() > 1_000_000 && !matches!(flags, 0 | 0x3c) {
                    continue; // takes its time
                }
                is(
                    lz4(data, Lz4 { flags, blocks }),
                    data,
                    &format!("flags {flags:x}, blocks {blocks}, {}", data.len()),
                );
            }
        }
    }
    // several one behind the other, of both kinds, with something in between that only others know
    let all = Lz4 { flags: 0x3c, blocks: 4 };
    let skipped = |n: u32| [&(0x184d_2a50 + n % 16).to_le_bytes()[..], &n.to_le_bytes(), &vec![7; n as usize]].concat();
    let twice = [&small[..], &large].concat();
    let (one, two) = (lz4(&small, all), lz4(&large, all));
    for (what, bytes) in [
        ("two", [&one[..], &two].concat()),
        ("with something else", [&skipped(5)[..], &one, &skipped(0), &two, &skipped(300_000)].concat()),
        ("old and new", [&old_lz4(&small)[..], &two].concat()),
        ("new and old", [&one[..], &old_lz4(&large)].concat()),
        ("old and old", [&old_lz4(&small)[..], &skipped(9), &old_lz4(&large)].concat()),
    ] {
        is(bytes, &twice, what);
    }
    is(old_lz4(&zeros.repeat(4)), &zeros.repeat(4), "old, with several blocks");
    // copies from as far away as there are, through all blocks, and from so near that they copy themselves
    let noise = content.make(Kind::Random, 65_535);
    for blocks in 4..8 {
        for (flags, what) in [(0, "blocks that know each other"), (0x20, "blocks that do not")] {
            is(lz4(&noise.repeat(40), Lz4 { flags, blocks }), &noise.repeat(40), what);
        }
    }
    let near: Vec<u8> = (1..70).flat_map(|n| noise[100 * n..][..n].repeat(400 / n + 3)).collect();
    is(lz4(&near, all), &near, "copies of themselves");
    // a TAR archive in it
    save(s.join("a.tar.lz4"), lz4(&tar(&[entry("x/y.txt", &small)]), all));
    let a = expect(&s, &s.join("a.tar.lz4"), of(&files([("x/y.txt", &small)]), Format::Other), "TAR");
    assert_eq!((&a.info().format_name[..], a.info().can_change), ("TAR, LZ4", false));

    let refused = |bytes: &[u8], code: Errc, what: &str| {
        save(&p, bytes);
        let r = open_with(&p, "").and_then(|a| a.check());
        fails(r, code, what);
    };
    for i in 0..one.len() {
        let mut bad = one.clone();
        bad[i] ^= 1 << (i % 8);
        save(&p, &bad);
        assert!(open_with(&p, "").and_then(|a| a.check()).is_err(), "damage in byte {i} of {}", one.len());
        if i > 4 {
            refused(&one[..i], Errc::Corrupt, &format!("cut after {i} bytes"));
        }
    }
    refused(&[&one[..], b"more"].concat(), Errc::Corrupt, "something behind it");
    // the scripts of the Linux kernel write behind it how large it was
    let of_kernel = |data: &[u8], size: usize| [&old_lz4(data)[..], &(size as u32).to_le_bytes()].concat();
    for data in [&small[..], &large, &zeros.repeat(2)] {
        is(of_kernel(data, data.len()), data, "an image of the kernel");
        refused(&of_kernel(data, data.len() - 1), Errc::Corrupt, "a size that is not its own");
        refused(&[&of_kernel(data, data.len())[..], b"more"].concat(), Errc::Corrupt, "something behind the size");
    }
    // tapes are filled up with zeros
    for n in [1, 3, 4, 5, 100_000] {
        for (what, bytes) in [("new", &one), ("old", &old_lz4(&small))] {
            is([&bytes[..], &vec![0; n]].concat(), &small, &format!("{what} and {n} zeros"));
            let more = [&bytes[..], &vec![0; n], b"x"].concat();
            refused(&more, Errc::Corrupt, &format!("{what}, {n} zeros and something behind them"));
        }
    }
    // the header with other blocks; its checksum is right
    let head = |flags: u8, more: &[u8]| {
        let head = [&[0x40 | flags, 0x40], more].concat();
        [&LZ4.to_le_bytes()[..], &head, &[(xxh32(&head) >> 8) as u8]].concat()
    };
    let block = |bytes: &[u8]| [&head(0x20, b"")[..], &(bytes.len() as u32).to_le_bytes(), bytes, &[0; 4]].concat();
    is(block(b"\x50hello"), b"hello", "a block by hand");
    for (what, bytes) in [
        ("a copy from nowhere", &b"\x50hello\x06\0\x10x"[..]),
        ("a copy of nothing", b"\x50hello\0\0\x10x"),
        ("letters that are not there", b"\x60hello"),
        ("a length without an end", b"\xf0\xff\xff"),
        ("half a distance", b"\x50hello\x01"),
    ] {
        refused(&block(bytes), Errc::Corrupt, what);
    }
    // the header allows 64 KB, and this would be 16 MB
    let much = [&b"\x1fx\x01\0"[..], &[255; 65_000], &[0, 0]].concat();
    refused(&block(&much), Errc::Corrupt, "more than a block may have");
    let long = [&head(0x20, b"")[..], &(70_000u32 | 1 << 31).to_le_bytes(), &[0; 70_004]].concat();
    refused(&long, Errc::Corrupt, "a block that is too long");
    refused(&[head(0x21, b"\x01\x02\x03\x04"), vec![0; 4]].concat(), Errc::Unsupported, "a dictionary");
}

/// A program that knows archives has the marks of all their kinds in it, and the library takes it for one that unpacks itself. Packed on its own it is a file like any other, and not a damaged archive.
#[test]
fn programs_that_know_archives() {
    let s = Scratch::new("programs");
    let of_windows = load("../../third_party/7-Zip/7z.dll");
    // the library looks at every sixteenth byte from 64 KB on
    let some = [b'-'; 0x10020];
    let of_linux = [&b"\x7fELF"[..], &some[4..], b"Rar!\x1a\x07\0", &some].concat();
    let pack = |method, data: &[u8]| pack_part(method, Level::Fast, data, &never()).unwrap();
    for (name, data) in [("7z.dll", &of_windows), ("7z.so", &of_linux)] {
        let mut all = vec![(".gz", "GZIP", gzip(data))];
        if can_be_made("a.tar.bz2") {
            all.push((".bz2", "BZIP2", pack(Method::Bzip2, data)));
            all.push((".xz", "XZ", pack(Method::Xz, data)));
        }
        for (ending, how, bytes) in all {
            let p = s.join(format!("{name}{ending}"));
            save(&p, bytes);
            let a = expect(&s, &p, of(&files([(name, data)]), Format::Other), ending);
            assert_eq!(a.info().format_name, how, "{name}{ending}");
        }
    }
}

#[test]
fn rar_archives() {
    let s = Scratch::new("rar");
    let large = Content::new("rar").make(Kind::Text, 300_000);
    let sound = rar(&[("notes.txt", b"some notes"), ("folder/größe.txt", &large)]);
    let want = files([("notes.txt", &b"some notes"[..]), ("folder/größe.txt", &large)]);
    let p = s.join("a.rar");
    save(&p, &sound);
    let a = expect(&s, &p, of(&want, Format::Other), "RAR");
    assert_eq!((&a.info().format_name[..], a.info().can_change), ("RAR 5", false));
    save(s.join("more.txt"), "more");
    let u = UpdateRequest { add: vec![s.join("more.txt").into()], ..Default::default() };
    fails(change(&p, &u, &CreateOptions::default()), Errc::Unsupported, "RAR was changed");
    assert!(load(&p) == sound, "RAR is not the same any more");
    // the library of Windows does not look at the checksums of such files, and that has to be said
    assert_eq!(a.info().has_checksums, with_7zip(), "RAR: whether damage would show");
    drop(a);
    let mut bad = sound;
    let at = bad.len() - 1000;
    bad[at] ^= 1;
    save(&p, bad);
    let a = good(open_with(&p, ""), "damaged RAR");
    if with_7zip() {
        fails(a.check(), Errc::Corrupt, "damaged RAR: test");
    }
}

/// Archives that are cut into parts of the same size.
#[test]
fn archives_in_parts() {
    let s = Scratch::new("parts");
    let folder = s.join("in");
    some_files(&folder, &mut Content::new("parts"), 10, 100_000);
    let want = files_in(&folder);
    for k in kinds() {
        good(pack(s.join(k.name), &folder, &CreateOptions::default()), k.name);
        let b = load(s.join(k.name));
        let part_name = |n: usize| s.join("cut").join(format!("{}.00{n}", k.name));
        for (n, part) in b.chunks(b.len() / 5 + 1).enumerate() {
            save(part_name(n + 1), part);
        }
        expect(&s, &part_name(1), of(&want, k.format), &format!("{} in parts", k.name));
        // one of them is gone
        fs::remove_file(part_name(3)).unwrap();
        match open_with(part_name(1), "") {
            Ok(a) => {
                let (have, complaint) = salvage(&s, &*a);
                assert!(complaint, "{}: nobody hears that a part is missing", k.name);
                for (name, data) in have {
                    assert!(want.get(&name) == Some(&data), "{}: part missing: {name}", k.name);
                }
            }
            Err(e) => assert_eq!((e.code, e.path), (Errc::NotFound, part_name(3)), "{}: which part is missing", k.name),
        }
    }
    // the last one is gone, and only a piece of the directory of a ZIP file was in there
    let b = load(s.join("a.zip"));
    let at = |mark: &[u8]| b.windows(4).rposition(|w| w == mark).unwrap();
    for cut in [at(b"PK\x01\x02") + 9, at(b"PK\x05\x06"), b.len() - 3] {
        let p = s.join("last.zip.001");
        save(&p, &b[..1000]);
        save(s.join("last.zip.002"), &b[1000..cut]);
        let what = format!("ZIP in parts, only the first {cut} bytes");
        let a = good(open_with(&p, ""), &what);
        assert!(a.info().damaged, "{what}: nobody hears that a part is missing");
        fails(a.check(), Errc::Corrupt, &what);
        assert_eq!(salvage(&s, &*a), (want.clone(), true), "{what}");
    }
    // behind a.999 comes a.1000
    good(pack(s.join("many.tar"), &folder, &CreateOptions::default()), "many parts");
    let b = load(s.join("many.tar"));
    for (n, part) in b.chunks(b.len() / 1100).enumerate() {
        save(s.join("cut").join(format!("many.tar.{:03}", n + 1)), part);
    }
    expect(&s, &s.join("cut/many.tar.001"), just(&want), "more than a thousand parts");
}

/// A ZIP file that lies in an archive as it is has an end of its own. Whoever looks for that first takes it for the whole archive, above all if a part ends right
/// behind it. So archives are cut at every place, and what comes out is always the outer one, or somebody hears that something is missing.
#[test]
fn archives_with_archives_in_them() {
    let s = Scratch::new("nested");
    let inner = Zip { comment: "inner".into(), ..Default::default() }.make(&[member("inside.txt", "INNER")]);
    let inner_seven = seven_zip(&[member("inside.txt", "INNER")]);
    let inner_tar = tar(&[entry("inside.txt", "INNER")]);
    let all = [("before.txt", &b"before"[..]), ("packed.zip", &inner), ("packed.7z", &inner_seven)];
    let others = |last: &[(&'static str, &[u8])]| -> Vec<(String, Vec<u8>)> {
        all.iter().chain(last).map(|(name, data)| (name.to_string(), data.to_vec())).collect()
    };
    let after = others(&[("zafter.txt", b"after")]);
    // the inner ZIP file is the very last thing
    let last = others(&[("last.zip", &inner)]);
    let with_tar = others(&[("packed.tar", &inner_tar), ("zafter.txt", b"after")]);
    let members = |files: &[(String, Vec<u8>)]| files.iter().map(|(n, d)| member(n, d)).collect::<Vec<_>>();
    let entries = |files: &[(String, Vec<u8>)]| files.iter().map(|(n, d)| entry(n, d)).collect::<Vec<_>>();
    let front = program(3000, "nothing");
    let zip_of = |z: Zip, files: &[(String, Vec<u8>)]| z.make(&members(files));
    let usual = Zip::default;
    let mut outer = Vec::new();
    for (which, files) in [("", &after), (", the last one a ZIP file", &last)] {
        let seven = seven_zip(&members(files));
        outer.extend(
            [
                ("a.zip", "ZIP", zip_of(usual(), files), files),
                ("a.zip", "ZIP with sizes behind", zip_of(Zip { sizes_behind: true, ..usual() }, files), files),
                ("a.zip", "ZIP64", zip_of(Zip { large: true, ..usual() }, files), files),
                ("a.zip", "ZIP with a comment", zip_of(Zip { comment: "a comment".into(), ..usual() }, files), files),
                ("a.exe", "program", zip_of(Zip { front: front.clone(), ..usual() }, files), files),
                (
                    "a.exe",
                    "program that the ZIP does not know",
                    zip_of(Zip { front: front.clone(), front_unknown: true, ..usual() }, files),
                    files,
                ),
                ("a.tar", "TAR", tar(&entries(files)), files),
                ("a.exe", "program with 7z", [&front[..], &seven].concat(), files),
                ("a.7z", "7z", seven, files),
            ]
            .map(|(name, what, bytes, files)| (name, format!("{what}{which}"), bytes, files)),
        );
    }
    outer.push(("a.tar", "TAR with a TAR".into(), tar(&entries(&with_tar)), &with_tar));
    let one = |name: &str, what: &str, bytes: &[u8], files: &[(String, Vec<u8>)]| {
        if name == "a.7z" && !with_7zip() || what.starts_with("program with 7z") && !with_7zip() {
            return;
        }
        let want: Files = files.iter().cloned().collect();
        let folder = s.join(what);
        let plain = folder.join(name);
        save(&plain, bytes);
        expect(&s, &plain, just(&want), what);
        // every place for the first of them, and for the others where something begins or ends, and beside that
        let mut cuts: Vec<usize> = (1..bytes.len()).collect();
        if what != "ZIP" && quick() {
            let marks = [
                &b"PK\x01\x02"[..],
                b"PK\x03\x04",
                b"PK\x05\x06",
                b"PK\x06",
                b"7z\xbc\xaf",
                b"ustar",
                b"after",
                b"INNER",
            ];
            let known = |at: usize| marks.iter().any(|m| bytes[at..].starts_with(m)) || inner_ends(bytes, &inner, at);
            let near: Vec<usize> = (0..bytes.len()).filter(|&at| known(at)).collect();
            cuts.retain(|cut| near.iter().any(|at| at.abs_diff(*cut) < 2) || cut % 512 == 0);
        }
        let try_some = |cuts: &[usize]| {
            let folder = s.join(format!("{what} from {}", cuts[0]));
            let (plain, parts) = (folder.join(name), [1, 2].map(|n| folder.join(format!("{name}.00{n}"))));
            for &cut in cuts {
                let what = format!("{what}, {cut} of {} bytes", bytes.len());
                save(&parts[0], &bytes[..cut]);
                save(&parts[1], &bytes[cut..]);
                let a = good(open_with(&parts[0], ""), &what);
                good(check_alone(&*a), &what);
                assert!(!a.info().damaged && !a.info().can_change, "{what}");
                let (have, complaint) = salvage_alone(&s, &*a);
                assert!(!complaint, "{what}: extract");
                same_files(&have, &want, &what);
                drop(a);
                fs::remove_file(&parts[1]).unwrap();
                save(&plain, &bytes[..cut]);
                for alone in [&parts[0], &plain] {
                    let what = format!("{what}, {} alone", alone.file_name().unwrap().display());
                    let Ok(a) = open_with(alone, "") else { continue };
                    let sound = check_alone(&*a).is_ok();
                    let (have, complaint) = salvage_alone(&s, &*a);
                    for (name, data) in &have {
                        assert!(want.get(name) == Some(data), "{what}: {name} is not from there, or not right");
                    }
                    // Many programs leave out what says where a TAR archive ends. Only a part of one makes it certain that something is missing.
                    let ends_there = name == "a.tar" && alone == &plain && cut % 512 == 0;
                    let is_told = !sound && complaint;
                    assert!(have == want || is_told || ends_there, "{what}: nobody hears that something is missing");
                }
            }
        };
        std::thread::scope(|scope| {
            cuts.chunks(cuts.len().div_ceil(8)).for_each(|some| _ = scope.spawn(|| try_some(some)));
        });
    };
    for (name, what, bytes, files) in &outer {
        one(name, what, bytes, files);
    }
}
/// Files packed with LZ4 or Zstandard can begin with something that is to be skipped, as those of pzstd do. A ZIP file that lies in there as it is does not pass for the whole archive then either.
#[test]
fn archives_behind_something_to_skip() {
    let s = Scratch::new("to-skip");
    let inner = Zip::default().make(&[member("inside.txt", "INNER")]);
    let want = files([("before.txt", &b"before"[..]), ("packed.zip", &inner[..])]);
    let tar = tar(&[entry("before.txt", "before"), entry("packed.zip", &inner)]);
    // both can store what they are given as it is
    let head = [0x60, 0x70];
    let check = (xxh32(&head) >> 8) as u8;
    let size = tar.len() as u32;
    let lz4 = join(&[&LZ4.to_le_bytes(), &head, &[check], &(size | 1 << 31).to_le_bytes(), &tar, &[0; 4]]);
    let zstd = join(&[b"\x28\xb5\x2f\xfd\xa0", &size.to_le_bytes(), &(size << 3 | 1).to_le_bytes()[..3], &tar]);
    assert!(size < 128 << 10);
    let skipped = |bytes: usize| join(&[&0x184d_2a50u32.to_le_bytes(), &(bytes as u32).to_le_bytes(), &vec![7; bytes]]);
    for (name, packed) in [("a.tar.lz4", lz4), ("a.tar.zst", zstd)] {
        if !can_be_made(name) && name.ends_with(".zst") {
            continue;
        }
        let some = [vec![], skipped(4), skipped(0), [skipped(4), skipped(3000)].concat()];
        for (i, front) in some.into_iter().enumerate() {
            let path = s.join(format!("{i}/{name}"));
            save(&path, join(&[&front, &packed]));
            expect(&s, &path, just(&want), &format!("{name}, {} bytes in front", front.len()));
        }
    }
}
/// Every file comes out on its own, wherever it lies. What is in one folder of a CAB file does not depend on the others: if one is damaged, everything in those behind it comes out.
#[test]
fn cab_files() {
    if !with_library() && !with_7zip() {
        return;
    }
    let (s, mut c) = (Scratch::new("cab"), Content::new("cab"));
    let list: Vec<(String, Vec<u8>)> =
        (0..24).map(|i| (format!("{i:02}.dat"), c.make(Kind::Random, 9000 + 700 * i))).collect();
    let list: Vec<(&str, &[u8])> = list.iter().map(|(name, data)| (&name[..], &data[..])).collect();
    let want = files(list.iter().copied());
    for per_folder in [1, 6, 24] {
        let folders: Vec<_> = list.chunks(per_folder).collect();
        let whole = cab(&folders);
        let path = s.join("a.cab");
        save(&path, &whole);
        let a = expect(&s, &path, of(&want, Format::Other), "a CAB file");
        for (i, e) in a.entries().iter().enumerate() {
            let what = format!("{per_folder} files in a folder: only {}", e.path);
            assert!(good(a.whole(i), &what) == want[&e.path], "{what}");
        }
        for (n, folder) in folders.iter().enumerate() {
            let what = format!("{per_folder} files in a folder, number {n} is damaged");
            let mut bad = whole.clone();
            let at = bad.windows(40).position(|x| x == &folder[0].1[100..140]).unwrap();
            bad[at] ^= 0x10;
            save(&path, &bad);
            let a = good(open_with(&path, ""), &what);
            let (there, complaint) = salvage(&s, &*a);
            assert!(complaint, "{what}, and nobody says so");
            let others = list.len() - folder.len();
            // the library of the system notices it too late to say which files are right, and says that
            for (i, e) in a.entries().iter().enumerate() {
                let one = a.whole(i);
                assert!(one.is_err() || one.is_ok_and(|x| x == want[&e.path]), "{what}: {} on its own", e.path);
            }
            if with_7zip() {
                assert!(there.iter().all(|(name, data)| want[name] == *data), "{what}: something is wrong");
                assert_eq!(there.len(), others, "{what}: {:?}", there.keys());
            }
            fails(a.check(), Errc::Corrupt, &what);
            // whoever only wants the last one gets it as well
            if n + 1 != folders.len() && with_7zip() {
                let last = a.entries().iter().position(|e| e.path == list[list.len() - 1].0).unwrap();
                assert!(good(a.whole(last), &what) == list[list.len() - 1].1, "{what}: the last one on its own");
            }
        }
    }
}
/// Two TAR archives behind one another, or one that somebody has written over a longer one: people hear that there is more than what they see. Zeros and other things that are no header are nothing to talk about.
#[test]
fn tar_archives_behind_one_another() {
    let s = Scratch::new("behind");
    let (one, two) = (tar(&[entry("one.txt", "1")]), tar(&[entry("two.txt", vec![b'2'; 3000])]));
    let large = tar(&[entry("one.txt", vec![b'1'; 700_000])]);
    let zeros = |n: usize| vec![0; n];
    let cases = [
        ("joined", [one.clone(), two.clone()].concat(), true),
        ("a large one first", [large.clone(), two.clone()].concat(), true),
        ("with zeros between", [one.clone(), zeros(600 * 512), two.clone()].concat(), true),
        ("only one block of zeros", [&one[..1024 + 512], &two[..]].concat(), true),
        ("zeros", [one.clone(), zeros(700_000)].concat(), false),
        ("something else", [one.clone(), vec![7; 5000]].concat(), false),
        ("half a header", [&one[..], &two[..300]].concat(), false),
        ("one", one, false),
    ];
    for (what, all, more) in cases {
        let mut ways = vec![
            ("a.tar", all.clone()),
            ("a.tar.gz", gzip(&all)),
            ("a.tar.lz4", lz4(&all, Lz4 { flags: 0x3c, blocks: 4 })),
        ];
        if can_be_made("a.tar.bz2") {
            let pack = |method| pack_part(method, Level::Fast, &all, &never()).unwrap();
            ways.extend([("a.tar.bz2", pack(Method::Bzip2)), ("a.tar.xz", pack(Method::Xz))]);
        }
        for (name, bytes) in ways {
            let what = format!("{name}, {what}");
            let path = s.join(name);
            save(&path, &bytes);
            let a = good(open_with(&path, ""), &what);
            assert_eq!(a.info().more_behind, more, "{what}");
            assert!(!a.info().damaged && a.entries().len() == 1, "{what}: only what is in front of the end is listed");
            good(a.check(), &what);
            drop(a);
            save(s.join("new.txt"), "new");
            let u = UpdateRequest { add: vec![s.join("new.txt").into()], ..Default::default() };
            if more {
                let why = fails(change(&path, &u, &CreateOptions::default()), Errc::Unsupported, &what);
                assert!(why.detail.contains("extra data at the end"), "{what}: {why}");
                assert!(load(&path) == bytes, "{what}: it was changed");
            }
        }
    }
}
/// Interrupted downloads and copies: people hear that the end is missing, and not just that the archive is damaged. That is not said if it is only damaged.
#[test]
fn archives_that_end_early() {
    let s = Scratch::new("ends-early");
    let mut c = Content::new("ends-early");
    let folder = s.join("in");
    for (name, kind, size) in
        [("text", Kind::Text, 90_000), ("noise", Kind::Random, 70_000), ("small", Kind::Text, 100)]
    {
        save(folder.join(name), c.make(kind, size));
    }
    let secret = CreateOptions { password: "secret".into(), ..Default::default() };
    let mut all: Vec<(String, Vec<u8>)> = Vec::new();
    for name in ["a.furl", "a.zip", "a.7z", "a.tar", "a.tar.gz", "a.tar.bz2", "a.tar.xz", "a.tar.zst"] {
        if can_be_made(name) {
            good(pack(s.join(name), &folder, &CreateOptions::default()), name);
            all.push((name.into(), load(s.join(name))));
        }
    }
    good(pack(s.join("secret.furl"), &folder, &secret), "with a password");
    all.push(("secret.furl".into(), load(s.join("secret.furl"))));
    for i in 0..3 {
        save(folder.join("changes"), c.make(Kind::Text, 3000 + i));
        good(
            snapshot(
                &s.join("v.furl"),
                &[Input::from(folder.clone())],
                &CreateOptions::default(),
                NO_PROGRESS,
                &never(),
            ),
            "a version",
        );
    }
    all.push(("v.furl".into(), load(s.join("v.furl"))));
    all.push(("a.tar.lz4".into(), lz4(&load(s.join("a.tar")), Lz4 { flags: 0x3c, blocks: 4 })));
    // a ZIP file that ends with another one, which nobody has packed, and one with a comment
    let inner = zip(&[member("inner.txt", "inside")]);
    let note = member("note.txt", "outside".repeat(200));
    all.push(("nested.zip".into(), zip(&[note.clone(), member("inner.zip", inner)])));
    all.push(("commented.zip".into(), Zip { comment: b"hello, world!".into(), ..Default::default() }.make(&[note])));
    let ends = |name: &str, bytes: &[u8]| {
        let path = s.join("cut").join(name);
        save(&path, bytes);
        ends_early(&path, &never())
    };
    for (name, whole) in &all {
        assert!(!ends(name, whole), "{name} is all there");
        // a TAR archive has nothing but zeros at its end, and nobody misses these
        let last = if name == "a.tar" { whole.iter().rposition(|b| *b != 0).unwrap() } else { whole.len() - 1 };
        for part in
            (1..40).map(|i| whole.len() * i / 40).chain([last - 9, last - 1, last]).filter(|n| *n > 600 && *n <= last)
        {
            let at_a_border = name == "a.tar" && part % 512 == 0;
            assert!(ends(name, &whole[..part]) || at_a_border, "{name}: {part} of {} bytes", whole.len());
        }
        if name.ends_with(".xz") {
            // by chance the last bytes of a part can be those that such a file ends with
            let part = [&whole[..whole.len() / 2], b"YZ"].concat();
            assert!(ends(name, &part), "{name}: half of it, and it ends like a whole one");
        }
        for part in 1..20 {
            let mut bad = whole.clone();
            bad[whole.len() * part / 20] ^= 0x41;
            assert!(!ends(name, &bad), "{name}: only byte {} is wrong", whole.len() * part / 20);
        }
    }
}
/// With one thread: many of these tests run side by side, and the archives are small.
fn check_alone(a: &dyn Archive) -> Result<()> {
    a.test_with_threads(1, NO_PROGRESS, &never())?.skipped.pop().map_or(Ok(()), |s| Err(s.reason))
}
fn salvage_alone(s: &Scratch, a: &dyn Archive) -> (Files, bool) {
    let to = s.fresh();
    let r = a.extract(&[], &to, &ExtractOptions { threads: 1, ..Default::default() }, NO_PROGRESS, &never());
    let files = files_in(&to);
    remove_all(&to).unwrap();
    (files, r.map_or(true, |r| !r.skipped.is_empty()))
}
fn inner_ends(all: &[u8], inner: &[u8], at: usize) -> bool {
    all[..at].ends_with(inner)
}

/// The same with a password, where even the names are locked. Whatever is wrong with the parts, somebody hears of it, and no file comes out that is not right.
#[test]
fn locked_archives_in_parts() {
    if !with_7zip() {
        return println!("there is no 7-Zip");
    }
    let s = Scratch::new("locked-parts");
    let mut content = Content::new("locked-parts");
    let pack_some = |name: &str, content: &mut Content| {
        let folder = s.join(name).join("in");
        for i in 0..12 {
            let kind = if i % 2 == 0 { Kind::Text } else { Kind::Random };
            save(folder.join(format!("{i}.txt")), content.make(kind, 9000));
        }
        let archive = s.join(format!("{name}.7z"));
        let options = CreateOptions { password: "secret".into(), ..Default::default() };
        good(pack(&archive, &folder, &options), name);
        (files_in(&folder), load(&archive))
    };
    let ((want, b), (_, other)) = (pack_some("one", &mut content), pack_some("two", &mut content));
    // the list of what is in there lies at the end, and is to lie in two parts
    let head = 32 + u64::from_le_bytes(b[12..20].try_into().unwrap()) as usize;
    let cuts_it = |size: &usize| (head + 4..b.len() - 4).any(|at| at % size == 0) && b.len() / size >= 4;
    let size = (5000..b.len() / 4).find(cuts_it).expect("a size that cuts the list in two");
    let parts: Vec<&[u8]> = b.chunks(size).collect();
    let put = |parts: &[Option<Vec<u8>>]| {
        let folder = s.fresh();
        for (n, part) in parts.iter().enumerate() {
            part.iter().for_each(|part| save(folder.join(format!("a.7z.{:03}", n + 1)), part));
        }
        folder.join("a.7z.001")
    };
    let all: Vec<Option<Vec<u8>>> = parts.iter().map(|x| Some(x.to_vec())).collect();
    let first = put(&all);
    let e = Expected { password: "secret", ..of(&want, Format::SevenZip) };
    let a = expect(&s, &first, e, "in parts");
    let (i, to) = (a.entries().iter().position(|e| e.path == "7.txt").unwrap() as u32, s.fresh());
    good(a.extract(&[i], &to, &ExtractOptions::default(), NO_PROGRESS, &never()), "one of them");
    same_files(&files_in(&to), &files([("7.txt", &want["7.txt"])]), "one of them");
    drop(a);
    fails(open_with(&first, ""), Errc::PasswordRequired, "without the password");
    fails(open_with(&first, "Secret"), Errc::WrongPassword, "with another password");
    let mut bad = parts[1].to_vec();
    bad[size / 2] ^= 1;
    let last = parts.len() - 1;
    let changed = |change: &dyn Fn(&mut Vec<Option<Vec<u8>>>)| {
        let mut parts = all.clone();
        change(&mut parts);
        put(&parts)
    };
    let foreign = other.chunks(size).nth(1).unwrap();
    for (what, first) in [
        ("the last one is missing", changed(&|p| p.truncate(last))),
        ("the second one is missing", changed(&|p| p[1] = None)),
        ("one is damaged", changed(&|p| p[1] = Some(bad.clone()))),
        ("two have changed places", changed(&|p| p.swap(1, 2))),
        ("one is there twice", changed(&|p| p.insert(1, p[1].clone()))),
        ("one is there in place of another", changed(&|p| p[2] = p[1].clone())),
        ("one belongs to another archive", changed(&|p| p[1] = Some(foreign.to_vec()))),
        ("the last one is cut off", changed(&|p| p[last] = Some(parts[last][..parts[last].len() - 1].to_vec()))),
    ] {
        let Ok(a) = open_with(&first, "secret") else { continue };
        assert!(a.check().is_err(), "{what}: test says that all is well");
        let (have, complaint) = salvage(&s, &*a);
        assert!(complaint, "{what}: nobody hears of it");
        for (name, data) in have {
            assert!(want.get(&name) == Some(&data), "{what}: {name} is wrong");
        }
    }
}

/// Small files, but beyond what 32 bits can say: between them is nothing, which takes no room on the disk.
#[test]
fn small_files_beyond_four_gigabytes() {
    const G: u64 = 1 << 30;
    let s = Scratch::new("beyond");
    let p = s.join("a.zip");
    let places = [
        ("at the beginning", 0),
        ("across 2 GB", 2 * G - 20),
        ("behind 2 GB", 2 * G + 5000),
        ("across 4 GB", 4 * G - 20),
        ("behind 4 GB", 4 * G + 9000),
        ("the last one", 4 * G + 70_000),
    ];
    let file = fs::File::create(&p).unwrap();
    make_sparse(&file);
    let mut directory = Vec::new();
    for (name, at) in places {
        // each as an archive of its own, of which the beginning goes to its place and the entry to the end
        let one = zip(&[member(name, format!("this is {name}"))]);
        let end = &one[one.len() - 22..];
        let from = u32::from_le_bytes(end[16..20].try_into().unwrap()) as usize;
        write_at(&file, at, &one[..from]);
        let mut entry = one[from..one.len() - 22].to_vec();
        if at >= u32::MAX.into() {
            let extra = [number(1, 2), number(8, 2), number(at, 8)].concat();
            entry[30..32].copy_from_slice(&number(extra.len() as u64, 2));
            entry[42..46].fill(0xff);
            entry.extend(extra);
        } else {
            entry[42..46].copy_from_slice(&number(at, 4));
        }
        directory.extend(entry);
    }
    let (at, size, n) = (4 * G + 100_000, directory.len() as u64, places.len() as u64);
    let long = [&b"PK\x06\x06"[..], &number(44, 8), &number(45, 2), &number(45, 2), &[0; 8]].concat();
    let long = [long, number(n, 8), number(n, 8), number(size, 8), number(at, 8)].concat();
    let locator = [&b"PK\x06\x07"[..], &[0; 4], &number(at + size, 8), &number(1, 4)].concat();
    let end = [&b"PK\x05\x06"[..], &[0; 4], &[0xff; 12], &[0; 2]].concat();
    write_at(&file, at, &[directory, long, locator, end].concat());
    drop(file);
    assert!(fs::metadata(&p).unwrap().len() > 4 * G);
    let want = |names: &[(&str, u64)]| files(names.iter().map(|(name, _)| (*name, format!("this is {name}"))));
    expect(&s, &p, of(&want(&places), Format::Zip), "beyond 4 GB").check().unwrap();
    // what lies in front of the last one goes, and with it all that is empty
    let remove = places[..5].iter().map(|(name, _)| name.to_string()).collect();
    good(change(&p, &UpdateRequest { remove, ..Default::default() }, &CreateOptions::default()), "delete");
    expect(&s, &p, of(&want(&places[5..]), Format::Zip), "only the last one");
    assert!(fs::metadata(&p).unwrap().len() < 1 << 20, "the empty stretches are still there");
}

/// macOS knows nothing of the numbers for large files: beyond 4 GB everything counts from zero again. What is large is empty here, and takes no room.
#[test]
fn zip_files_of_macos_beyond_four_gigabytes() {
    if !with_7zip() {
        return println!("there is no 7-Zip, and nobody else can read them");
    }
    let s = Scratch::new("macos");
    let p = s.join("a.zip");
    let file = fs::File::create(&p).unwrap();
    make_sparse(&file);
    const LARGE: u64 = 2_300_000_000;
    let (mut at, mut directory, mut want) = (0, Vec::new(), Files::new());
    for i in 0..6 {
        let (name, text) = (format!("{i}.txt"), format!("this is number {i}"));
        // sizes and checksum behind the content, but for the large ones
        for (name, data, size) in
            [(name.clone(), text.as_bytes(), text.len() as u64), (format!("{i}.large"), b"", LARGE)]
        {
            let is_large = data.is_empty();
            if is_large && i % 2 == 0 {
                continue;
            }
            let mut one = Zip { sizes_behind: !is_large, ..Default::default() }.make(&[member(&name, data)]);
            let from = one.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
            for place in [18, 22, from + 20, from + 24].into_iter().filter(|_| is_large) {
                one[place..place + 4].copy_from_slice(&number(size, 4));
            }
            write_at(&file, at, &one[..from]);
            let mut entry = one[from..one.len() - 22].to_vec();
            entry[42..46].copy_from_slice(&number(at & 0xffff_ffff, 4));
            directory.extend(entry);
            at += from as u64 + if is_large { size } else { 0 };
        }
        want.insert(name, text.into_bytes());
    }
    let numbers = [number(9, 2), number(9, 2), number(directory.len() as u64, 4), number(at & 0xffff_ffff, 4)].concat();
    write_at(&file, at, &[&directory[..], b"PK\x05\x06\0\0\0\0", &numbers, &[0; 2]].concat());
    drop(file);
    assert!(at > 1 << 32);
    let a = good(open_with(&p, ""), "a large ZIP file by macOS");
    assert_eq!((a.info().files, a.info().damaged), (9, false));
    for (i, x) in a.entries().iter().enumerate() {
        match want.get(&x.path) {
            Some(text) => assert_eq!(good(a.whole(i), &x.path), *text),
            None => assert_eq!(x.size, LARGE),
        }
    }
}

/// Every file in a ZIP archive can have a password of its own, and nobody has to know all of them. That is no damage.
#[test]
fn zip_files_with_two_passwords() {
    let s = Scratch::new("two-passwords");
    let p = s.join("two.zip");
    save(&p, zip_with_two_passwords(&s));
    // the one of the first file opens the archive
    let x = good(open_with(&p, "first"), "open");
    let to = s.fresh();
    let r = good(x.extract_all(&to), "extract");
    assert_eq!(files_in(&to).into_keys().collect::<Vec<_>>(), ["a.txt"]);
    assert_eq!(r.skipped.len(), 1);
    assert!(r.skipped[0].path.ends_with("b.txt"), "{:?}", r.skipped);
    assert_eq!(r.skipped[0].reason.code, Errc::WrongPassword, "{:?}", r.skipped);
    // Nothing is known to be wrong with a file that has another password.
    for (password, other) in [("first", "b.txt"), ("second", "a.txt")] {
        let x = good(open_with(&p, password), password);
        let r = good(x.test(NO_PROGRESS, &never()), password);
        assert_eq!((r.files, r.skipped.len()), (1, 1), "{password}: {:?}", r.skipped);
        let why = &r.skipped[0];
        assert!(why.path.ends_with(other) && why.reason.leaves_it_open(), "{password}: {why:?}");
        assert_eq!(why.reason.to_string(), DAMAGED_OR_LOCKED);
    }
    // The same if the end is missing, and with it the directory. Files behind the one with another password come out as well.
    if !with_library() || library_is_old() {
        return;
    }
    let all = load(&p);
    let directory = all.windows(4).position(|x| x == b"PK\x01\x02").unwrap();
    let cut = s.join("cut.zip");
    // Furl only says behind a file how large it is, and nobody can find that without its password. So the second one ends the archive.
    save(&cut, &all[..directory]);
    let x = good(open_with(&cut, "first"), "open what is left of Furl's own");
    assert!(x.entries().len() == 1 && x.info().damaged);
    let to = s.fresh();
    fails(x.extract_all(&to), Errc::Corrupt, "the directory is missing");
    assert_eq!(files_in(&to), files([("a.txt", "a.txt")]));
    fails(open_with(&cut, "third"), Errc::WrongPassword, "right for none");
    // Others say it in front of the file.
    let parts = [with_sizes_in_front(&all), with_sizes_in_front(&zip(&[member("c.txt", "c.txt")]))].concat();
    save(&cut, parts.concat());
    for (password, mine) in [("second", "b.txt"), ("first", "a.txt")] {
        let x = good(open_with(&cut, password), password);
        let to = s.fresh();
        let why = fails(x.extract_all(&to), Errc::Corrupt, "the directory is missing");
        assert!(why.detail != NOTHING_RECOVERED, "{why:?}");
        assert_eq!(files_in(&to), files([(mine, mine), ("c.txt", "c.txt")]), "{password}");
    }
    fails(open_with(&cut, "third"), Errc::WrongPassword, "right for none of them");
    let x = good(open_with(&cut, "first"), "open what is left");
    let named = |name: &str| x.entries().iter().position(|e| e.path == name).unwrap() as u32;
    let r = x.extract(&[named("a.txt"), named("b.txt")], &s.fresh(), &ExtractOptions::default(), NO_PROGRESS, &never());
    let r = good(r, "two of them");
    assert_eq!((r.files, r.skipped.len()), (1, 1), "{:?}", r.skipped);
    assert_eq!(r.skipped[0].reason.to_string(), DAMAGED_OR_LOCKED);
}

/// Such as 3.7.2, which Ubuntu 24.04 has. In a ZIP file without its directory it gives up at the first file that it cannot read, also at one with another password, and says so.
fn library_is_old() -> bool {
    furl_engine::archive::other::library_version() < 3_008_000
}
/// A ZIP file that has lost its end, and whose first file is damaged on top of that. The password is right for the others all the same.
#[test]
fn cut_zip_files_with_a_password() {
    if !with_library() || library_is_old() {
        return;
    }
    let (s, mut c) = (Scratch::new("cut-with-password"), Content::new("cut-with-password"));
    let folder = s.join("in");
    (0..4).for_each(|i| save(folder.join(format!("{i}.txt")), c.make(Kind::Text, 3000 + i)));
    let (p, want) = (s.join("a.zip"), files_in(&folder));
    good(pack(&p, &folder, &CreateOptions { password: "secret".into(), ..Default::default() }), "create");
    let sound = with_sizes_in_front(&load(&p));
    // behind the header, the name and 11 bytes about the method: the salt, what tells whether the password is right, and the data
    let begin = 30 + usize::from(sound[0][26]) + usize::from(sound[0][28]);
    for at in [begin + 3, begin + 17, begin + 40, sound[0].len() - 3] {
        let mut parts = sound.clone();
        parts[0][at] ^= 4;
        save(&p, parts.concat());
        let to = s.fresh();
        let a = good(open_with(&p, "secret"), &format!("byte {at}"));
        fails(a.extract_all(&to), Errc::Corrupt, "the directory is missing");
        let there = files_in(&to);
        assert!(
            there.len() == 3 && there.iter().all(|(name, data)| want[name] == *data),
            "byte {at}: {:?}",
            there.keys()
        );
        fails(open_with(&p, "wrong"), Errc::WrongPassword, &format!("byte {at}: with a wrong password"));
    }
}

/// In 7z archives, too, each file can have a password of its own, but a wrong one looks like damage there. So Furl names both, for the files that it cannot read and for no others.
#[test]
fn a_7z_archive_with_two_passwords() {
    if !with_7zip() {
        return;
    }
    let (s, archive) = (Scratch::new("two-passwords-7z"), Path::new("tests/others/two-passwords.7z"));
    let all = [("a.txt", "The price is 1333.", "first"), ("b.txt", "The price is 2666.", "second")];
    for (mine, other) in [(0, 1), (1, 0)] {
        let (name, text, password) = all[mine];
        let a = good(open_with(archive, password), password);
        let r = good(a.test(NO_PROGRESS, &never()), password);
        assert_eq!((r.files, r.skipped.len()), (1, 1), "{password}: {:?}", r.skipped);
        assert!(r.skipped[0].path.ends_with(all[other].0), "{password}: {:?}", r.skipped);
        assert_eq!(r.skipped[0].reason.detail, DAMAGED_OR_LOCKED, "{password}");
        let to = s.fresh();
        let r = good(a.extract_all(&to), password);
        assert_eq!(r.skipped.len(), 1, "{password}: {:?}", r.skipped);
        assert_eq!(files_in(&to), files([(name, text)]), "{password}");
    }
    fails(open_with(archive, "third"), Errc::WrongPassword, "right for none");
}

/// Single flipped bits, missing ends, exchanged bytes: whatever `test()` says is in order must be right.
#[test]
fn damage() {
    let s = Scratch::new("damage");
    let mut content = Content::new("damage");
    let folder = s.join("in");
    some_files(&folder, &mut content, 6, 3000);
    let want = files_in(&folder);
    let r = &mut content.rng;
    for k in kinds() {
        for level in [Level::Balanced, Level::Store] {
            good(pack(s.join(k.name), &folder, &at_level(level)), k.name);
            let sound = load(s.join(k.name));
            let (mut noticed, rounds) = (0, or_long(40, 400));
            for round in 0..rounds {
                let mut b = sound.clone();
                let at = r.below(b.len());
                let what = match round % 5 {
                    4 => {
                        b.truncate(at);
                        format!("cut to {at} bytes")
                    }
                    3 => {
                        b.iter_mut().skip(at).take(8).for_each(|b| *b = r.number() as u8);
                        format!("other bytes at {at}")
                    }
                    _ => {
                        let bit = r.below(8);
                        b[at] ^= 1 << bit;
                        format!("byte {at}, bit {bit}")
                    }
                };
                let what = format!("{}, {level:?}: {what}", k.name);
                let p = s.join("bad").join(k.name);
                save(&p, b);
                let Ok(a) = open_with(&p, "") else {
                    noticed += 1;
                    continue;
                };
                let sound = a.check().is_ok();
                noticed += u32::from(!sound);
                let (have, complaint) = salvage(&s, &*a);
                if k.format == Format::Tar {
                    continue;
                }
                if sound {
                    // once on GitHub a damaged 7z archive was something else all of a sudden, with a single file in it
                    let i = a.info();
                    let what = format!(
                        "{what}, opened as {} with {} files, {} bytes",
                        i.format_name, i.files, i.bytes_unpacked
                    );
                    same_files(&have, &want, &what);
                    assert!(!complaint, "{what}: extracting fails, the test does not");
                }
                // a file that is there is right, or it was reported
                if !complaint && a.info().files as usize == want.len() {
                    for (name, data) in &have {
                        assert!(want.get(name).is_none_or(|x| x == data), "{what}: {name} is wrong");
                    }
                }
            }
            println!("{:<10} {level:?}: {noticed} of {rounds} noticed", k.name);
        }
    }
}

/// A disk that does not read a place of an archive any more: that costs the files that need it, and no others, just as if somebody had overwritten the place. Many kinds have no checksums for contents. There the
/// disk is the only one who tells, and what comes out must be right as well. Whoever changes such an archive gets it done as a whole or not at all.
#[test]
fn archives_on_a_disk_with_bad_sectors() {
    const SECTOR: usize = 4096;
    let (s, mut c) = (Scratch::new("bad-sectors"), Content::new("bad-sectors"));
    let folder = s.join("in");
    for i in 0..12 {
        // some are smaller than a sector, some lie in several
        let size = if i % 3 == 0 { 300 + c.rng.below(2000) } else { 5000 + c.rng.below(20_000) };
        let kind = if i % 2 == 0 { Kind::Random } else { Kind::Text };
        save(folder.join(format!("FILE{i:02}.DAT")), c.make(kind, size));
    }
    let want = files_in(&folder);
    let list: Vec<(&str, &[u8])> = want.iter().map(|(name, data)| (&name[..], &data[..])).collect();
    let members: Vec<TarMember> = list.iter().map(|(name, data)| entry(name, data)).collect();
    // what it is called, its password, its bytes, and what is in it
    let mut all: Vec<(String, &str, Vec<u8>, Files)> = Vec::new();
    for k in kinds() {
        for level in [Level::Balanced, Level::Store] {
            good(pack(s.join(k.name), &folder, &at_level(level)), k.name);
            all.push((k.name.into(), "", load(s.join(k.name)), want.clone()));
        }
        // the library of Linux cannot read 7z archives with a password
        if k.format == Format::Zip || k.format == Format::SevenZip && (cfg!(windows) || with_7zip()) {
            let o = CreateOptions { password: "secret".into(), ..CreateOptions::default() };
            good(pack(s.join(k.name), &folder, &o), k.name);
            all.push((k.name.into(), "secret", load(s.join(k.name)), want.clone()));
        }
    }
    let one = |name: &str, data: &[u8]| files([(name, data)]);
    let disk = [&list[1].1[..5 * 512], &c.make(Kind::Random, 90 * 512)].concat();
    let text = c.make(Kind::Code, 300_000);
    all.push(("a.tar.lz4".into(), "", lz4(&tar(&members), Lz4 { flags: 0x3c, blocks: 4 }), want.clone()));
    all.push(("a.rar".into(), "", rar(&list), want.clone()));
    all.push(("a.txt.gz".into(), "", gzip(&text), one("a.txt", &text)));
    all.push(("a.zpaq".into(), "", zpaq::one_version(&list), want.clone()));
    all.push(("a.zpaq".into(), "secret", zpaq::encrypted(&zpaq::one_version(&list), "secret"), want.clone()));
    all.push(("older.zpaq".into(), "", zpaq::one_by_one(&list), want.clone()));
    if with_library() {
        all.push(("a.iso".into(), "", iso(&list), want.clone()));
        all.push(("a.cpio".into(), "", cpio(&list), want.clone()));
    }
    if with_7zip() {
        // a disk that nobody knows, and one with files
        all.push(("a.vhd".into(), "", vhd(&disk), one("a.img", &disk)));
        all.push(("fat.img".into(), "", disks::fat("", &list), want.clone()));
    }
    save(s.join("more.txt"), "more");
    let request = UpdateRequest { add: vec![s.join("more.txt").into()], ..Default::default() };
    // what is wrong, all of it at once
    let faults = Mutex::new(Vec::new());
    for (name, password, sound, want) in &all {
        let open = |path: &Path| open_with(path, password);
        let name = &if password.is_empty() { name.clone() } else { format!("secret/{name}") };
        let path = s.join("sound").join(name);
        save(&path, sound);
        let (there, complaint) = salvage(&s, &*good(open(&path), name));
        assert!(there == *want && !complaint, "{name}: {:?} came out, not {:?}", there.keys(), want.keys());
        let sectors = sound.len().div_ceil(SECTOR);
        let (costs, asked) = (AtomicU32::new(0), AtomicU32::new(0));
        let look = |n: usize| {
            let what = format!("{name}, sector {n} of {sectors}");
            let fault = |of: String| faults.lock().unwrap().push(format!("{what}: {of}"));
            let (bad, overwritten) = (s.fresh().join(name), s.fresh().join(name));
            let place = n * SECTOR..((n + 1) * SECTOR).min(sound.len());
            let refused = place.start as u64..place.end as u64;
            let disk = BadDisk { file: bad.clone(), places: vec![refused], code: BAD_SECTOR, ..Default::default() };
            // what is packed as a whole ends there, as nobody can say what of the rest is right
            let is_packed = name.contains(".tar.") || name.ends_with(".gz");
            let mut b = sound.clone();
            if is_packed {
                b.truncate(place.start);
            } else {
                b[place.clone()].iter_mut().for_each(|x| *x ^= 0x5a);
            }
            save(&overwritten, &b);
            save(&bad, sound);
            pretend_bad(disk.clone());
            // what comes out, the first complaint of extracting and testing, and whether it can be changed
            let left = |path: &Path| -> (Files, [Option<Error>; 2], bool) {
                let a = match open(path) {
                    Ok(a) => a,
                    Err(e) => return (Files::new(), [Some(e.clone()), Some(e)], false),
                };
                let to = s.fresh();
                let why = match a.extract_all(&to) {
                    Ok(r) => r.skipped.into_iter().next().map(|x| x.reason),
                    Err(e) => Some(e),
                };
                (files_in(&to), [why, a.check().err()], a.info().can_change)
            };
            let ((mut there, why, can_change), (mut others, others_why, _)) = (left(&bad), left(&overwritten));
            // of a file that is packed on its own there is what comes before, under a name that says so
            let parts = [&mut there, &mut others].map(|x| x.remove("a (incomplete).txt"));
            if parts[0] != parts[1] || parts[0].iter().any(|x| x.is_empty() || !want["a.txt"].starts_with(x)) {
                let sizes = parts.map(|x| x.map(|x| x.len()));
                fault(format!("the part of a file that comes before is not what it should be: {sizes:?}"));
            }
            asked.fetch_max(repair(&bad).unwrap().refused.len() as u32, Ordering::Relaxed);
            for (name, data) in &there {
                if want.get(name) != Some(data) {
                    let right = want.get(name).map_or(&[][..], |x| x);
                    let first = data.iter().zip(right).position(|(a, b)| a != b).unwrap_or(right.len().min(data.len()));
                    let there = &data[first..(first + 8).min(data.len())];
                    let of = right.len();
                    fault(format!(
                        "{name} has come out, and is wrong from {first} of {of} on, {} bytes: {there:?}",
                        data.len()
                    ));
                }
            }
            others.retain(|name, data| want.get(name) == Some(data));
            // whoever unpacks these is ours, and hands on everything up to there
            let is_ours = name.ends_with(".gz") || name.ends_with(".lz4");
            let is_enough = match is_packed {
                true => others.keys().all(|name| there.contains_key(name)) && (!is_ours || there.len() == others.len()),
                // behind a damaged header the library may find the next one or not
                false => there.keys().eq(others.keys()) || name == "a.cpio" && contains(&sound[place], b"070701"),
            };
            // that of Linux does not say exactly where the bytes of a file lie in a RAR archive, and may not find the next one behind a damaged header
            let is_vague = !cfg!(windows) && !with_7zip() && name == "a.rar";
            let is_enough = is_enough || is_vague && there.keys().all(|name| others.contains_key(name));
            if !is_enough {
                let (there, others) = (there.keys(), others.keys());
                fault(format!("{there:?} came out, and {others:?} of the other one; {why:?}; {others_why:?}"));
            }
            let is_all = there.len() == want.len();
            if !is_all && why.iter().any(Option::is_none) {
                fault("something is lost, and nobody hears of it".into());
            }
            costs.fetch_add(u32::from(!is_all), Ordering::Relaxed);

            // whoever changes it
            save(&bad, sound);
            pretend_bad(disk);
            let r = change(&bad, &request, &CreateOptions { password: password.to_string(), ..Default::default() });
            repair(&bad);
            match r {
                Ok(_) => {
                    let (mut there, complaint) = salvage(&s, &*good(open(&bad), &what));
                    if there.remove("more.txt").as_deref() != Some(b"more") {
                        fault("nothing was added".into());
                    }
                    if there != *want || complaint {
                        fault("something was lost when it was changed, and nobody has said so".into());
                    }
                }
                Err(e) if load(&bad) != *sound => fault(format!("it is another one, in spite of {e}")),
                // whoever could open it hears what is in the way
                Err(e) if can_change && !e.detail.contains("so nothing was changed") => fault(format!("{e:?}")),
                Err(_) => {}
            }
            for p in [&bad, &overwritten] {
                remove_all(p.parent().unwrap()).unwrap();
            }
        };
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            (0..8).for_each(|_| {
                scope.spawn(|| {
                    while let n = next.fetch_add(1, Ordering::Relaxed)
                        && n < sectors
                    {
                        look(n);
                    }
                });
            });
        });
        let (costs, asked) = (costs.into_inner(), asked.into_inner());
        println!("{name}: {costs} of {sectors} sectors cost something, and the disk was asked {asked} times at most");
        if costs as usize * 2 < sectors {
            faults.lock().unwrap().push(format!("{name}: only {costs} of {sectors} sectors are needed"));
        }
        if asked > 20 {
            faults.lock().unwrap().push(format!("{name}: the disk was asked {asked} times for the same place"));
        }
    }
    let faults = faults.into_inner().unwrap();
    assert!(faults.is_empty(), "{} faults:\n{}", faults.len(), faults.join("\n"));
}

/// A download that has stopped halfway: every file that is complete in front of the cut comes out, none is wrong, and somebody says that something is missing.
#[test]
fn archives_that_are_cut_off() {
    let (s, mut c) = (Scratch::new("cut-off"), Content::new("cut-off"));
    // nothing to pack, copies of what came before, and words
    let mut one = |i: usize| match i % 3 {
        0 => c.make(Kind::Random, 22_000),
        1 => c.make(Kind::Random, 700).repeat(28),
        _ => c.make(Kind::Text, 17_000),
    };
    let want = files((0..16).map(|i| (format!("in/{i:02}.dat"), one(i))));
    let members: Vec<TarMember> = want.iter().map(|(name, data)| entry(name, data)).collect();
    let deflated = |data: &[u8]| {
        let rng = &mut Rng::new("cut-off");
        Wrap::Gzip.around(&Packer::usual(5).pack(data, rng), data, rng)
    };
    let in_blocks = |flags: u8, blocks: u8| move |data: &[u8]| lz4(data, Lz4 { flags, blocks });
    type Pack<'a> = &'a dyn Fn(&[u8]) -> Vec<u8>;
    let ways: [(&str, &str, Pack); 7] = [
        ("stored", "a.tar.gz", &|data| gzip(data)),
        ("packed", "a.tar.gz", &deflated),
        ("small blocks", "a.tar.lz4", &in_blocks(0x20, 4)),
        ("small blocks that know each other", "a.tar.lz4", &in_blocks(0x3c & !0x20, 4)),
        ("a large block", "a.tar.lz4", &in_blocks(0, 7)),
        ("a large block with checksums", "a.tar.lz4", &in_blocks(0x3c, 7)),
        ("the old kind", "a.tar.lz4", &old_lz4),
    ];
    for (what, name, pack) in ways {
        let whole = pack(&tar(&members));
        // Whoever packs only the files up to this one makes nearly the same, so that is how much it takes until this one is complete.
        let takes: Vec<usize> = (1..=members.len()).map(|n| pack(&tar_part(&members[..n])).len() + 1500).collect();
        let (path, mut most) = (s.join(name), 0);
        for cut in (1..24).map(|n| whole.len() * n / 24 + n % 7) {
            let what = format!("{name}, {what}, {cut} of {} bytes", whole.len());
            save(&path, &whole[..cut]);
            let complete = takes.iter().filter(|&&n| n <= cut).count();
            most = most.max(complete);
            let a = match open_with(&path, "") {
                Ok(a) => a,
                Err(e) => {
                    assert!(complete == 0, "{what}: {complete} files are complete, and {e:?}");
                    continue;
                }
            };
            fails(a.check(), Errc::Corrupt, &what);
            let (there, complaint) = salvage(&s, &*a);
            assert!(complaint, "{what}: something is missing, and nobody says so");
            for (name, data) in &there {
                assert!(want[name] == *data, "{what}: {name} is wrong");
            }
            assert!(there.len() >= complete, "{what}: {} files instead of {complete}", there.len());
        }
        assert!(most > 12, "{name}, {what}: never more than {most} files were expected");
        // The last bytes are checksums, marks for the end and zeros behind the last file.
        for back in 1..=12 {
            save(&path, &whole[..whole.len() - back]);
            let what = format!("{name}, {what}, without the last {back} bytes");
            let a = good(open_with(&path, ""), &what);
            fails(a.check(), Errc::Corrupt, &what);
            let (there, complaint) = salvage(&s, &*a);
            assert!(complaint, "{what}: something is missing, and nobody says so");
            same_files(&there, &want, &what);
        }
    }
}

/// Half a "log.txt.gz": what can still be read comes out, under a name that says that it is not all. If it is only damaged, nobody can tell which part of it is right, and nothing comes out.
#[test]
fn single_files_that_are_cut_off() {
    let (s, mut c) = (Scratch::new("cut-single"), Content::new("cut-single"));
    // one that the library sees all of before it says what it is, one that is written at once, and one that is written in pieces
    for size in [9000, 300_000, 3_000_000] {
        let data = c.make(Kind::Text, size);
        let part_of = |method| pack_part(method, Level::Fast, &data, &never()).unwrap();
        let rng = &mut Rng::new("cut-single");
        let mut all = vec![
            ("log.txt.gz", Wrap::Gzip.around(&Packer::usual(5).pack(&data, rng), &data, rng)),
            ("log.gz", gzip(&data)),
            ("log.txt.lz4", lz4(&data, Lz4 { flags: 0x3c, blocks: 4 })),
        ];
        if can_be_made("a.tar.bz2") {
            all.push(("log.txt.bz2", part_of(Method::Bzip2)));
            all.push(("log.txt.xz", part_of(Method::Xz)));
        }
        for (name, whole) in all {
            let path = s.join(name);
            let (full, part) =
                if name == "log.gz" { ("log", "log (incomplete)") } else { ("log.txt", "log (incomplete).txt") };
            let mut most = 0;
            for cut in (1..12).map(|n| whole.len() * n / 12).chain([whole.len() - 1]) {
                let what = format!("{name}, {cut} of {} bytes", whole.len());
                save(&path, &whole[..cut]);
                let a = match open_with(&path, "") {
                    Ok(a) => a,
                    // some hand over nothing before a whole block is there
                    Err(e) => {
                        assert_eq!(e.code, Errc::Corrupt, "{what}");
                        assert!(cut < 1500 || !name.ends_with(".gz"), "{what}: something is there");
                        continue;
                    }
                };
                assert_eq!(a.entries().iter().map(|e| &e.path[..]).collect::<Vec<_>>(), [part], "{what}");
                assert!(a.info().damaged && !a.info().can_change, "{what}: it looks like a sound one");
                fails(a.check(), Errc::Corrupt, &what);
                fails(a.whole(0), Errc::Corrupt, &format!("{what}: somebody takes it for all of it"));
                let to = s.fresh();
                save(to.join(full), "older");
                let extract = || a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, &never());
                let why = fails(extract(), Errc::Corrupt, &what);
                assert_eq!(why.detail, PART_RECOVERED, "{what}");
                let mut there = files_in(&to);
                assert_eq!(there.remove(full).as_deref(), Some(&b"older"[..]), "{what}: the file of that name stays");
                let got = there.remove(part).unwrap_or_else(|| panic!("{what}: nothing came out"));
                assert!(there.is_empty() && !got.is_empty() && data.starts_with(&got), "{what}: it is wrong");
                assert_eq!(got.len() as u64, a.entries()[0].size, "{what}: it is as large as the list says");
                most = most.max(got.len());
                let why = fails(extract(), Errc::Corrupt, &what);
                assert_eq!(why.detail, OLDER_ONES_STAY, "{what}: once more to the same folder");
            }
            assert!(most > size / 2, "{name}: never more than {most} of {size} bytes");
            for at in (1..8).map(|n| whole.len() * n / 8) {
                let mut bad = whole.clone();
                bad[at] ^= 0x41;
                save(&path, &bad);
                fails(
                    open_with(&path, "").and_then(|a| a.check()),
                    Errc::Corrupt,
                    &format!("{name}: byte {at} is wrong"),
                );
                let names =
                    open_with(&path, "").map_or(Vec::new(), |a| a.entries().iter().map(|e| e.path.clone()).collect());
                assert!(!names.iter().any(|n| n == part), "{name}: byte {at} is wrong, and nothing is missing");
            }
        }
    }
    // no disk takes a name of more than 255 letters
    let long = "n".repeat(250);
    save(s.join(format!("{long}.gz")), &gzip(c.make(Kind::Text, 90_000))[..50_000]);
    let a = good(open_with(s.join(format!("{long}.gz")), ""), "a long name");
    assert_eq!(a.entries()[0].path, format!("{} (incomplete)", "n".repeat(242)));
}

/// How often one wrong byte makes a GZIP file look as if its end were missing, and the other way round.
#[test]
#[ignore = "measures"]
fn cut_or_damaged() {
    let (s, mut c) = (Scratch::new("cut-or-damaged"), Content::new("cut-or-damaged"));
    for (kind, size) in [
        (Kind::Text, 3000),
        (Kind::Text, 90_000),
        (Kind::Code, 300_000),
        (Kind::Random, 70_000),
        (Kind::Text, 2_000_000),
    ] {
        let data = c.make(kind, size);
        for level in ["stored", "packed"] {
            let rng = &mut Rng::new("x");
            let whole = if level == "stored" {
                gzip(&data)
            } else {
                Wrap::Gzip.around(&Packer::usual(5).pack(&data, rng), &data, rng)
            };
            let path = s.join("a.gz");
            let n = 1500.min(whole.len());
            let (mut looks_cut, mut looks_whole) = (0, 0);
            for i in 0..n {
                let at = whole.len() * i / n;
                let mut bad = whole.clone();
                bad[at] ^= 1 << (i % 8);
                save(&path, &bad);
                looks_cut += u32::from(ends_early(&path, &never()));
                if at > 20 {
                    save(&path, &whole[..at]);
                    looks_whole += u32::from(!ends_early(&path, &never()));
                }
            }
            println!(
                "{size:8} {level}: of {n}, {looks_cut} only damaged look cut off, {looks_whole} cut off look only damaged"
            );
        }
    }
}

/// What is packed as a whole has one checksum behind all of it. If that is wrong or missing, nobody can tell which file is damaged. So whoever extracts a single one hears of it as well, and what was there
/// before stays.
#[test]
fn damaged_archives_replace_nothing() {
    let (s, mut c) = (Scratch::new("replace"), Content::new("replace"));
    let want = files([("notes.txt", c.make(Kind::Random, 40_000)), ("report.txt", b"The price is 1333.".to_vec())]);
    let folder = s.join("in");
    want.iter().for_each(|(name, data)| save(folder.join(name), data));
    let all = tar(&[entry("report.txt", &want["report.txt"]), entry("notes.txt", &want["notes.txt"])]);
    let price = |b: &[u8]| b.windows(4).position(|x| x == b"1333").expect("it is stored");
    // the name, the sound one, and the byte that is wrong in the other one
    let mut archives: Vec<(&str, Vec<u8>, usize)> = Vec::new();
    for (name, b) in [("a.tar.gz", gzip(&all)), ("a.tar.lz4", lz4(&all, Lz4 { flags: 0x24, blocks: 4 }))] {
        let at = price(&b);
        archives.push((name, b, at));
    }
    for k in kinds().filter(|k| k.name.starts_with("a.tar.")) {
        good(pack(s.join(k.name), &folder, &at_level(Level::Balanced)), k.name);
        let b = load(s.join(k.name));
        let middle = b.len() / 2;
        archives.push((k.name, b, middle));
    }
    let extract = |a: &dyn Archive, which: &[u32], to: &Path| {
        a.extract(which, to, &ExtractOptions::default(), NO_PROGRESS, &never())
    };
    for (name, sound, at) in archives {
        let (path, mut bad) = (s.join("archives").join(name), sound.clone());
        bad[at] ^= 8;
        for (b, is_damaged) in [(&sound, false), (&bad, true)] {
            save(&path, b);
            let what = format!("{name}, damaged: {is_damaged}");
            let a = match open_with(&path, "") {
                Ok(a) => a,
                // if the block with everything in it is damaged, nothing is there that could replace anything
                Err(e) => {
                    assert!(is_damaged && e.code == Errc::Corrupt, "{what}: {e:?}");
                    continue;
                }
            };
            let report = a.entries().iter().position(|e| e.path == "report.txt").map(|i| i as u32);
            let Some(report) = report else {
                assert!(is_damaged, "{what}: it is not listed");
                continue;
            };
            for which in [vec![], vec![report]] {
                let (old, new) = (s.fresh(), s.fresh());
                save(old.join("report.txt"), "older");
                let (over, beside) = (extract(&*a, &which, &old), extract(&*a, &which, &new));
                let there = load(old.join("report.txt"));
                if !is_damaged {
                    good(over, &what);
                    good(beside, &what);
                    assert!(there == want["report.txt"], "{what}, {which:?}: it was not replaced");
                    continue;
                }
                fails(over, Errc::Corrupt, &format!("{what}, {which:?}: over an older one"));
                assert_eq!(&there[..], b"older", "{what}, {which:?}: it was replaced");
                fails(beside, Errc::Corrupt, &format!("{what}, {which:?}: where nothing was"));
            }
            if is_damaged {
                fails(a.whole(report as usize), Errc::Corrupt, &format!("{what}: somebody reads it"));
            }
        }
    }
    // Two of them are certain to show what is in front of the damage, and what people hear about it.
    for (name, b) in [("b.tar.gz", gzip(&all)), ("b.tar.lz4", lz4(&all, Lz4 { flags: 0x24, blocks: 4 }))] {
        let mut b = b;
        let at = price(&b);
        b[at] ^= 8;
        save(s.join(name), &b);
        let a = good(open_with(s.join(name), ""), name);
        let report = a.entries().iter().position(|e| e.path == "report.txt").expect("it is listed") as u32;
        let (old, new) = (s.fresh(), s.fresh());
        save(old.join("report.txt"), "older");
        let why = fails(extract(&*a, &[report], &old), Errc::Corrupt, name);
        assert_eq!(why.detail, OLDER_ONES_STAY, "{name}: people hear that the older one has stayed");
        let why = fails(extract(&*a, &[report], &new), Errc::Corrupt, name);
        assert_ne!(why.detail, OLDER_ONES_STAY, "{name}: nothing was there");
        assert_eq!(load(new.join("report.txt")), b"The price is 9333.".map(|b| b), "{name}: whoever wants it gets it");
    }
}

/// What is unpacked can come in pieces of any size, and the name of the first file in a TAR archive can look like the beginning of a program.
#[test]
fn tar_archives_in_small_pieces() {
    let s = Scratch::new("pieces");
    let (one, other) = (entry("MZ-project.txt", "here is the first file"), entry("other.txt", "a second file"));
    let all = tar(&[one, other]);
    let members = files([("MZ-project.txt", "here is the first file"), ("other.txt", "a second file")]);
    let program = [&b"MZ"[..], &[7; 3000]].concat();
    let how = Lz4 { flags: 0x24, blocks: 4 };
    type InTwo = fn(&[u8], &[u8], Lz4) -> Vec<u8>;
    let ways: [(&str, InTwo); 2] =
        [("gz", |a, b, _| [gzip(a), gzip(b)].concat()), ("lz4", |a, b, how| [lz4(a, how), lz4(b, how)].concat())];
    for at in [1, 2, 100, 128, 257, 511, 512, 513] {
        for (ending, in_two) in ways {
            let p = s.join(format!("a.tar.{ending}"));
            save(&p, in_two(&all[..at], &all[at..], how));
            expect(&s, &p, just(&members), &format!("{ending}, a TAR archive cut at {at}"));
            // a program stays one
            let p = s.join(format!("setup.exe.{ending}"));
            save(&p, in_two(&program[..at], &program[at..], how));
            expect(&s, &p, just(&files([("setup.exe", &program)])), &format!("{ending}, a program cut at {at}"));
        }
    }
}

/// A file that claims to be empty but has a checksum is damaged, however it is packed, and somebody has to say so.
#[test]
fn empty_files_with_a_checksum() {
    let s = Scratch::new("not-empty");
    for method in [0, 8, 9, 12, 14, 93, 95] {
        let mut b = zip(&[Member { method, ..member("a.txt", "whatever this is") }, member("b.txt", "good")]);
        for (record, size) in [(b"PK\x01\x02", 24), (b"PK\x03\x04", 22)] {
            let at = size + b.windows(4).position(|w| w == record).unwrap();
            b[at..at + 4].fill(0);
        }
        let p = s.join("a.zip");
        save(&p, b);
        let a = good(open_with(&p, ""), "open");
        fails(a.check(), Errc::Corrupt, &format!("method {method}"));
        let (have, complaint) = salvage(&s, &*a);
        assert!(complaint, "method {method}: nobody says that something is missing");
        same_files(&have, &files([("b.txt", "good")]), &format!("method {method}"));
    }
}

/// One archive object in the hands of several threads.
#[test]
fn several_threads_with_one_archive() {
    let s = Scratch::new("together");
    let folder = s.join("in");
    some_files(&folder, &mut Content::new("together"), 20, 100_000);
    let want = files_in(&folder);
    for k in kinds() {
        good(pack(s.join(k.name), &folder, &CreateOptions::default()), k.name);
        let a = good(open_with(s.join(k.name), ""), k.name);
        let over = AtomicBool::new(false);
        let wrong = AtomicU32::new(0);
        std::thread::scope(|scope| {
            for first in 0..3 {
                let (a, over, wrong, want) = (&*a, &over, &wrong, &want);
                scope.spawn(move || {
                    let mut i = first;
                    while !over.load(Ordering::Relaxed) {
                        let e = &a.entries()[i];
                        if !e.is_folder() && a.whole(i).ok().as_ref() != Some(&want[&e.path]) {
                            wrong.fetch_add(1, Ordering::Relaxed);
                        }
                        i = (i + 1) % a.entries().len();
                    }
                });
            }
            for _ in 0..or_long(4, 20) {
                wrong.fetch_add(a.check().is_err().into(), Ordering::Relaxed);
            }
            over.store(true, Ordering::Relaxed);
        });
        assert_eq!(wrong.into_inner(), 0, "{} in several threads", k.name);
    }
}

#[test]
fn cancelling() {
    let s = Scratch::new("cancelling");
    let mut content = Content::new("cancelling");
    let folder = s.join("in");
    some_files(&folder, &mut content, 30, or_long(60_000, 400_000));
    save(folder.join("large"), content.make(Kind::Text, or_long(1_000_000, 6_000_000)));
    let work = s.join("work");
    fs::create_dir_all(&work).unwrap();
    for k in kinds() {
        let archive = work.join(k.name);
        good(pack(&archive, &folder, &CreateOptions::default()), k.name);
        for _ in 0..or_long(2, 6) {
            let after = content.rng.below(6) as u32;
            let cancelled = |doing: &str, run: &dyn Fn(Option<ProgressFn>, &StopToken) -> Result<Stats>| {
                let (stop, n) = (never(), AtomicU32::new(0));
                let watch = |_: &Progress| {
                    if n.fetch_add(1, Ordering::Relaxed) >= after {
                        stop.stop();
                    }
                };
                if let Err(e) = run(Some(&watch), &stop) {
                    assert_eq!(e.code, Errc::Cancelled, "{}: {doing}: {e}", k.name);
                }
            };
            let options = CreateOptions::default();
            cancelled("creating", &|p, stop| create(&archive, &inputs_in(&folder), &options, p, stop));
            let a = good(open_with(&archive, ""), &format!("{}: open after a cancelled run", k.name));
            cancelled("testing", &|p, stop| a.test(p, stop));
            let to = s.fresh();
            cancelled("extracting", &|p, stop| a.extract(&[], &to, &ExtractOptions::default(), p, stop));
            for (name, data) in files_in(&to) {
                let source = folder.join(if name == "large again" { "large" } else { &name });
                assert!(load(source) == data, "{}: half a file after cancelling: {name}", k.name);
            }
            remove_all(&to).unwrap();
            drop(a);
            let u = UpdateRequest { add: vec![input(folder.join("large"), "large again")], ..Default::default() };
            cancelled("changing", &|p, stop| update(&archive, &u, &options, p, stop));
            for e in fs::read_dir(&work).unwrap() {
                let name = e.unwrap().file_name();
                assert!(KINDS.iter().any(|x| *x.name == *name), "{}: left {name:?} behind", k.name);
            }
        }
    }
}

/// Those who read ahead, write behind or belong to somebody else's library wait as well, and nobody for one who waits.
#[test]
fn pausing() {
    let s = Scratch::new("pausing");
    let mut content = Content::new("pausing");
    let folder = s.join("in");
    some_files(&folder, &mut content, 30, or_long(60_000, 400_000));
    save(folder.join("large"), content.make(Kind::Text, or_long(1_000_000, 6_000_000)));
    let all = files_in(&folder);
    for k in kinds() {
        let archive = s.join(k.name);
        for password in if k.format == Format::Zip || k.format == Format::SevenZip { &["", "x"][..] } else { &[""] } {
            let options = CreateOptions { password: password.to_string(), ..Default::default() };
            let what = |doing: &str| format!("{}, password {password:?}: {doing} with pauses", k.name);
            let make = |stop: &StopToken| create(&archive, &inputs_in(&folder), &options, NO_PROGRESS, stop);
            good(with_pauses(make).0, &what("creating"));
            let u = UpdateRequest { add: vec![input(folder.join("large"), "large again")], ..Default::default() };
            good(with_pauses(|stop| update(&archive, &u, &options, NO_PROGRESS, stop)).0, &what("changing"));
            let (a, to) = (good(open_with(&archive, password), &what("opening")), s.fresh());
            good(with_pauses(|stop| a.test(NO_PROGRESS, stop)).0, &what("testing"));
            let extract = |stop: &StopToken| a.extract(&[], &to, &ExtractOptions::default(), NO_PROGRESS, stop);
            good(with_pauses(extract).0, &what("extracting"));
            let mut there = files_in(&to);
            assert!(there.remove("large again").is_some_and(|data| data == all["large"]), "{}", what("changing"));
            same_files(&there, &all, &what("extracting"));
            remove_all(&to).unwrap();
        }
    }
}

/// 7z archives of a 7-Zip that has additional codecs. If they are packed with Zstandard they open: `7z.dll` does not know that method for them, and gets it from Furl. ZPAQ is not known here, and that is no damage.
/// They were made with 7-Zip 26.06 and codecs called Zstandard and Zpaq1, out of what is calculated here: `7z a -m0=BCJ -m1=Zstandard zstandard.7z in`, the second one with `-m0=Zstandard -ms=off -mhe=on -psecret`.
#[test]
fn archives_with_additional_codecs() {
    let s = Scratch::new("more-codecs");
    let others = |name: &str| Path::new("tests/others").join(name);
    let squares: String = (0..3000).map(|i| format!("{i} times {i} is {}\n", i * i)).collect();
    // something like a program: every fifth instruction calls one of a few functions
    let mut calls = Vec::new();
    for i in 0..4000i32 {
        let to = i * i % 7 * 4096 - calls.len() as i32;
        calls.push(0xe8);
        calls.extend(to.to_le_bytes());
        calls.extend([0x48, 0x89, 0xc0 | (i % 8) as u8, 0x90, 0x85, 0xc0, 0x74, (i % 16) as u8]);
    }
    let all = [("in/squares.txt", squares.into_bytes()), ("in/calls.dll", calls), ("in/empty.txt", Vec::new())];
    let all: Files = all.map(|(name, x)| (name.to_string(), x)).into();
    // The library of 7-Zip knows this method since 24.01, and the one that comes with Furl is newer. That of Linux knows it by itself if it is new enough, but no passwords for 7z archives.
    let is_known = open_with(others("zstandard.7z"), "").and_then(|a| a.check()).is_ok();
    assert!(is_known || !cfg!(windows) || !with_7zip(), "the library that comes with Furl does not know Zstandard");
    if !is_known && with_7zip() {
        let r =
            good(good(open_with(others("zstandard.7z"), ""), "an old one").test(NO_PROGRESS, &never()), "an old one");
        assert!(!r.skipped.is_empty() && r.skipped.iter().all(|x| x.reason.is_unknown_method()), "{:?}", r.skipped);
    }
    for (name, password) in [("zstandard.7z", ""), ("zstandard-secret.7z", "secret")] {
        if is_known && (password.is_empty() || with_7zip()) {
            expect(&s, &others(name), Expected { password, ..of(&all, Format::SevenZip) }, name);
        }
    }
    if is_known {
        let mut bytes = load(others("zstandard.7z"));
        bytes[5000] ^= 1;
        save(s.join("damaged.7z"), &bytes);
        let a = good(open_with(s.join("damaged.7z"), ""), "damaged");
        fails(a.check(), Errc::Corrupt, "damaged");
        let stop = StopToken::new();
        stop.stop();
        fails(a.test(NO_PROGRESS, &stop), Errc::Cancelled, "cancelled");
    }
    let a = good(open_with(others("zpaq.7z"), ""), "ZPAQ");
    let r = good(a.test(NO_PROGRESS, &never()), "ZPAQ");
    let [x] = &r.skipped[..] else { panic!("{:?}", r.skipped) };
    assert!(x.reason.is_unknown_method(), "{:?}", x.reason);
    if with_7zip() {
        assert_eq!(x.reason.detail, "Furl doesn't support ZPAQ compression.");
    }
    // all that have a name, and one that has none
    let with_method = |number: &[u8]| {
        let bytes = b"whatever";
        let head = [
            &[1, 4, 6, 0, 1, 9, 8, 0, 7, 11, 1, 0, 1, number.len() as u8][..],
            number,
            &[12, 8, 10, 1],
            &archive::other::crc32(0, bytes).to_le_bytes(),
            &[0, 0, 5, 1, 17, 5, 0, b'a', 0, 0, 0, 0, 0],
        ]
        .concat();
        let place = [
            &8u64.to_le_bytes()[..],
            &(head.len() as u64).to_le_bytes(),
            &archive::other::crc32(0, &head).to_le_bytes(),
        ]
        .concat();
        [&b"7z\xbc\xaf\x27\x1c\0\x04"[..], &archive::other::crc32(0, &place).to_le_bytes(), &place, bytes, &head]
            .concat()
    };
    for (number, name) in [
        (&[4, 0xf7, 0x11, 2][..], "Brotli compression"),
        (&[4, 0xf7, 0x11, 4], "LZ4 compression"),
        (&[4, 0xf7, 0x11, 5], "LZ5 compression"),
        (&[4, 0xf7, 0x11, 6], "Lizard compression"),
        (&[0x3f, 0x3c, 0xef, 0xae, 4, 0x60], "Density compression"),
        (&[0x3f, 0x11, 0x22, 0x33], "this archive's compression method"),
    ] {
        save(s.join("a.7z"), with_method(number));
        let r = good(open_with(s.join("a.7z"), ""), name);
        let r = good(r.test(NO_PROGRESS, &never()), name);
        let [x] = &r.skipped[..] else { panic!("{name}: {:?}", r.skipped) };
        assert!(x.reason.is_unknown_method(), "{:?}", x.reason);
        if with_7zip() {
            assert_eq!(x.reason.detail, format!("Furl doesn't support {name}."));
        }
    }
}

/// Devices, pipes and sockets are said to be there and not made, in all kinds of archives alike. In ZIP and 7z files they look like empty files.
#[test]
fn devices() {
    let s = Scratch::new("devices");
    let with_mode =
        |name: &str, data: &str, mode: u32| Member { outside: mode << 16 | 0x8000, made_by: 3, ..member(name, data) };
    let members = [
        with_mode("disk", "", 0o060_660),
        with_mode("empty", "", 0o100_644),
        with_mode("pipe", "", 0o010_644),
        with_mode("socket", "", 0o140_755),
        with_mode("terminal", "", 0o020_620),
        // for Windows this is something else: a file with no content that is there as a whole
        Member { outside: 0x2000_0020, ..member("other", "") },
        // and one that OneDrive always keeps on the PC
        Member { outside: 0x0008_0020, ..member("kept", "here") },
        with_mode("x.txt", "content", 0o100_644),
    ];
    // where there are modes, none is made up out of these attributes
    let of_windows = |a: &dyn Archive, what: &str| {
        for x in a.entries().iter().filter(|x| ["other", "kept"].contains(&&x.path[..])) {
            assert_eq!(x.attributes & 0x8000, 0, "{what}: {} has a mode: {:x}", x.path, x.attributes);
        }
    };
    save(s.join("new"), "more");
    for (name, format, bytes) in
        [("a.zip", Format::Zip, zip(&members)), ("a.7z", Format::SevenZip, seven_zip(&members))]
    {
        let p = s.join(name);
        save(&p, bytes);
        let mut want = files([("empty", ""), ("other", ""), ("kept", "here"), ("x.txt", "content")]);
        let a = expect(&s, &p, Expected { refused: 4, ..of(&want, format) }, name);
        of_windows(&*a, name);
        let can_change = a.info().can_change;
        assert!(can_change || !with_7zip(), "{name}");
        drop(a);
        if can_change {
            // they stay what they are when something else changes
            good(
                change(
                    &p,
                    &UpdateRequest { add: vec![s.join("new").into()], ..Default::default() },
                    &CreateOptions::default(),
                ),
                name,
            );
            want.insert("new".into(), b"more".to_vec());
            of_windows(&*expect(&s, &p, Expected { refused: 4, ..of(&want, format) }, name), name);
        }
    }
}

/// How a block of ZPAQ begins, up to where it says how long its head is.
const SIGNATURE_OF_ZPAQ: &[u8] = b"7kSt\xa0\x31\x83\xd3\x8c\xb2\x28\xb0\xd3zPQ\x02\x01";
/// Files that are no archives at all, or only look like some.
#[test]
fn strangers() {
    let s = Scratch::new("strangers");
    let mut content = Content::new("strangers");
    let cases: [(&str, Vec<u8>); 15] = [
        ("empty.zip", b"".into()),
        ("text.zip", b"This is not an archive.".into()),
        ("random.7z", content.make(Kind::Random, 5000)),
        ("head.7z", b"7z\xbc\xaf\x27\x1c\0\x04".into()),
        ("head.rar", b"Rar!\x1a\x07\x01\0".into()),
        ("zeros.tar", vec![0; 3000]),
        // on a bad disk, zeros can stand where something else was
        ("zeros.furl", vec![0; 84_000]),
        ("zeros", vec![0; 84_000]),
        ("begins with zeros.furl", [vec![0; 4096], content.make(Kind::Random, 50_000)].concat()),
        ("begins with zeros.7z", [vec![0; 4096], content.make(Kind::Random, 50_000)].concat()),
        ("head.gz", b"\x1f\x8b\x08".into()),
        ("head.xz", b"\xfd7zXZ\0\0\x04".into()),
        ("head.zst", b"\x28\xb5\x2f\xfd".into()),
        ("head.zpaq", SIGNATURE_OF_ZPAQ.into()),
        ("picture.iso", content.make(Kind::Dense, 60_000)),
    ];
    for (name, bytes) in cases {
        save(s.join(name), bytes);
        match open_with(s.join(name), "") {
            Ok(_) => assert!(matches!(name, "zeros.tar" | "head.rar"), "{name} was opened"), // these pass for empty ones
            Err(e) => {
                let fine = matches!(e.code, Errc::NotAnArchive | Errc::Corrupt | Errc::Unsupported);
                assert!(fine, "{name}: {e}");
            }
        }
    }
    fails(open_with(s.join("missing.zip"), ""), Errc::NotFound, "a file that is not there");
    // empty archives are fine
    save(s.join("nothing.zip"), zip(&[]));
    expect(&s, &s.join("nothing.zip"), of(&Files::new(), Format::Zip), "ZIP without files");
    // anything at all
    let heads: [&[u8]; 13] = [
        SIGNATURE_OF_ZPAQ,
        b"PK\x03\x04",
        b"PK\x05\x06",
        b"7z\xbc\xaf\x27\x1c\0\x04",
        b"Rar!\x1a\x07\0",
        b"MSCF",
        b"\x1f\x8b\x08",
        b"BZh9",
        b"\xfd7zXZ\0",
        b"\x28\xb5\x2f\xfd",
        b"xar!",
        b"070701",
        b"!<arch>\n",
    ];
    for _ in 0..or_long(100, 3000) {
        let size = 1 + content.rng.below(3000);
        let mut b = content.any(size);
        let head = *content.rng.pick(&heads);
        let n = head.len().min(b.len());
        b[..n].copy_from_slice(&head[..n]);
        save(s.join("any"), b);
        if let Ok(a) = open_with(s.join("any"), "") {
            _ = a.check();
        }
    }
}

/// What 7-Zip and WinRAR make that unpacks itself: a program, perhaps something for it to know, and an archive.
#[test]
fn behind_a_program() {
    let s = Scratch::new("behind");
    let want = files([("a.txt", "Hello"), ("b/c.txt", "World")]);
    let members: Vec<Member> = want.iter().map(|(name, data)| member(name, data)).collect();
    let stored: Vec<(&str, &[u8])> = want.iter().map(|(name, data)| (&name[..], &data[..])).collect();
    let program = handmade::program(0x16000, "any program");
    let plain = s.join("plain.exe");
    save(&plain, &program);
    fails(open_with(&plain, ""), Errc::NotAnArchive, "no archive in there");
    assert!(!is_archive(&plain) && !is_archive(&s.join("nowhere.exe")));
    for (name, between, archive) in [
        ("7z", "", handmade::seven_zip(&members)),
        ("7z with settings", ";!@Install@!UTF-8!\nTitle=\"x\"\n;!@InstallEnd@!", handmade::seven_zip(&members)),
        ("RAR", "", handmade::rar(&stored)),
        ("ZIP", "", handmade::zip(&members)),
        ("ZPAQ", "", zpaq::one_version(&stored)),
    ] {
        let file = s.join(format!("{name}.exe"));
        let all = [&program[..], between.as_bytes(), &archive].concat();
        save(&file, &all);
        assert!(is_archive(&file), "{name}");
        let a = good(open_with(&file, ""), name);
        assert!(!a.info().can_change, "{name}");
        good(a.check(), name);
        let to = s.fresh();
        good(a.extract_all(&to), name);
        same_files(&files_in(&to), &want, name);
        drop(a);
        // changed it would be no program any more
        let request = UpdateRequest { add: vec![input(&plain, "new.exe")], ..Default::default() };
        fails(change(&file, &request, &Default::default()), Errc::Unsupported, name);
        assert!(load(&file) == all, "{name} stays as it was");
    }
}
