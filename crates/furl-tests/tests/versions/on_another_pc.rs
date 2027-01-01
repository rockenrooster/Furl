//! Archives that lie on another PC, and a connection that breaks, at every single request that there is.
use furl_tests::elsewhere::{DEAD, Gets, Line, Mounted, Request};

use super::*;

/// The header and both pages. Everything else lies behind them.
const FRONT: usize = 3 * PAGE;
fn is_page(request: &Request) -> bool {
    matches!(request, Request::Write(at, _) if (PAGE as u64..FRONT as u64).contains(at))
}
/// The numbers of the versions that are there, and what the archive says about itself if something is wrong.
fn versions_in(archive: &Path, password: &str) -> Result<(Vec<u32>, String)> {
    let a = open_with(archive, password)?;
    Ok((a.info().versions.iter().map(|v| v.number).collect(), a.info().flaw.clone()))
}
/// In the tests of `elsewhere.rs` all archives lie elsewhere anyway.
fn is_done_already() -> bool {
    start();
    elsewhere::is_everywhere()
}

/// Whatever somebody does to an archive over there, and wherever the connection breaks: all versions are what they were, and either nothing has happened, or all of it. The next one who tries can go on.
#[test]
fn a_line_that_breaks_at_every_request() {
    break_everywhere("");
}
#[test]
fn a_line_that_breaks_with_a_password() {
    break_everywhere("secret");
}
fn break_everywhere(password: &str) {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let s = Scratch::new(&format!("breaks{password}"));
    let (tried, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let o = CreateOptions { password: password.into(), threads: 3, ..at_level(Level::Fast) };
    let past = Past::new(&s, &format!("breaks{password}"), 3, &o);
    for (k, (way, gone)) in WAYS.into_iter().enumerate() {
        // `there`: the file on the other PC, `far`: what it is called here
        let on = |with: &dyn Fn(Line) -> Line| {
            let folder = s.fresh();
            let (there, far) = (folder.join("there.furl"), folder.join("far.furl"));
            save(&there, &past.bytes);
            let at = Mounted::to_change(&far, &there, with);
            let r = change_in_a_way(k, &far, &past.desk.folder, &past.some, &o);
            let asked = at.line.asked();
            drop(at);
            (r, asked, there, far)
        };
        let (r, all, there, far) = on(&|line| line);
        assert_eq!(good(r, way).archive, far);
        let after = versions_in(&there, password).unwrap().0;
        assert_eq!(after, if gone == 0 { vec![1, 2, 3, 4] } else { vec![2, 3] });
        let page = all.iter().position(is_page).unwrap();
        println!("{way}: {} requests, the first page is number {page}", all.len());
        let mut cases = Vec::new();
        for at in 0..all.len() {
            for gets in [Gets::Nowhere, Gets::Halfway, Gets::There] {
                // to read half of something is to read nothing
                if gets != Gets::Halfway || matches!(all[at], Request::Write(..)) {
                    cases.push((at, gets, at % 2 == 0));
                }
            }
        }
        side_by_side(&cases, |&(at, gets, works_again)| {
            let what = format!("{way}, password {password:?}, request {at} of {} gets {gets:?}", all.len());
            let (r, asked, there, far) = on(&|line| line.breaks(at, gets, works_again));
            tried.fetch_add(1, Relaxed);
            // other threads may have been about to ask, but nobody begins with a page then
            assert!(asked.len() <= at + 40 && !asked[at + 1..].iter().any(is_page), "{what}: {:?}", &asked[at..]);
            if let Err(e) = &r {
                assert_eq!((e.code, &e.detail[..], &e.path), (Errc::Io, DEAD, &far), "{what}");
            }
            let (now, flaw) = good(versions_in(&there, password), &what);
            let is_done = now == after;
            assert!(is_done || now == [1, 2, 3], "{what}: {now:?}");
            assert!(is_done || r.is_err(), "{what}: nothing has happened, and nobody hears of it");
            assert!(!is_done || at >= page, "{what}: it has happened too early");
            // only a page can be half written so that somebody notices
            let is_torn = gets == Gets::Halfway && is_page(&asked[at]);
            assert!(flaw.is_empty() || is_torn, "{what}: {flaw}");
            let bytes = load(&there);
            if at < page {
                assert!(bytes[..past.bytes.len()] == past.bytes, "{what}: it is not as it was");
            }
            past.is_all_there(&there, password, if is_done { gone } else { 0 }, &what);
            if is_done {
                done.fetch_add(1, Relaxed);
                if k == 0 {
                    is_as_it_was(&s, &there, 4, password, &past.last, &what);
                }
            }
            // the next one
            let at = Mounted::to_change(&far, &there, |line| line);
            let r = good(keep(&far, &past.desk.folder, &o), &format!("{what}, the next one"));
            drop(at);
            let number = r.version.unwrap().number;
            assert!(number > *now.last().unwrap(), "{what}");
            is_as_it_was(&s, &there, number, password, &past.last, &format!("{what}, the next one"));
            past.is_all_there(&there, password, if is_done { gone } else { 0 }, &format!("{what}, the next one"));
            assert_eq!(fs::metadata(&there).unwrap().len(), r.bytes_packed, "{what}: something is left behind it");
            remove_all(there.parent().unwrap()).unwrap();
        });
    }
    let (tried, done) = (tried.into_inner(), done.into_inner());
    assert!(tried > 300 && done > 50 && tried - done > 100, "{tried} times, and {done} times it was done all the same");
}

/// The first version has no archive that it could go into. Whatever is left when it breaks off says so, and nobody takes that for an empty archive, or for a damaged one.
#[test]
fn a_first_version_that_breaks_off() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let (s, mut c) = (Scratch::new("first"), Content::new("first"));
    let folder = s.join("in");
    some_files(&folder, &mut c, 10, 60_000);
    let tree = look(&folder);
    for password in ["", "secret"] {
        let o = CreateOptions { password: password.into(), ..at_level(Level::Fast) };
        let on = |with: &dyn Fn(Line) -> Line| {
            let own = s.fresh();
            let (there, far) = (own.join("there.furl"), own.join("far.furl"));
            save(&there, b"");
            let at = Mounted::to_change(&far, &there, with);
            (keep(&far, &folder, &o), at.line.asked(), there, far)
        };
        let (r, all, there, _) = on(&|line| line);
        assert_eq!(good(r, "all of it").version.unwrap().number, 1);
        is_as_it_was(&s, &there, 1, password, &tree, "all of it");
        // the page is the only thing that is written over
        assert_eq!(all[0], Request::Write(0, FRONT));
        let page = all.iter().rposition(is_page).unwrap();
        let mut cases = Vec::new();
        for (at, request) in all.iter().enumerate() {
            cases.extend([(at, Gets::Nowhere), (at, Gets::There)]);
            cases.extend(matches!(request, Request::Write(..)).then_some((at, Gets::Halfway)));
        }
        side_by_side(&cases, |&(at, gets)| {
            let what = format!("password {password:?}, request {at} of {} gets {gets:?}", all.len());
            let (r, _, there, far) = on(&|line| line.breaks(at, gets, at % 2 == 1));
            match r {
                Err(e) => assert_eq!((e.code, &e.detail[..], &e.path), (Errc::Io, DEAD, &far), "{what}"),
                Ok(_) => assert!(at > page + 2, "{what}: nobody hears of it"),
            }
            let now = versions_in(&there, password);
            // A page has to be written as a whole, and the other PC sees to that. But its second half often is what it was.
            let is_torn = at == page && gets == Gets::Halfway;
            if at > page || at == page && gets == Gets::There || is_torn && now.is_ok() {
                assert_eq!(now.unwrap(), (vec![1], String::new()), "{what}");
                return is_as_it_was(&s, &there, 1, password, &tree, &what);
            }
            let e = now.expect_err(&what);
            let is_begun = at > 0 || gets == Gets::There;
            match is_begun && !is_torn {
                true => assert_eq!((e.code, &e.detail[..]), (Errc::InvalidArgument, NO_VERSION_YET), "{what}"),
                false => assert!(matches!(e.code, Errc::NotAnArchive | Errc::Corrupt), "{what}: {e:?}"),
            }
            if is_torn {
                return;
            }
            // Nobody takes that for something that can be changed, or that has versions to forget ...
            let at = Mounted::to_change(&far, &there, |line| line);
            let request = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
            let e = fails(change(&far, &request, &o), Errc::InvalidArgument, &what);
            assert_eq!(e.detail, NO_VERSION_YET, "{what}");
            assert!(drop_versions(&far, &[1], &o).is_err(), "{what}");
            // ... but the next version is the first one, also with another password
            let other = CreateOptions { password: "other".into(), ..o.clone() };
            assert_eq!(good(keep(&far, &folder, &other), &what).version.unwrap().number, 1, "{what}");
            drop(at);
            is_as_it_was(&s, &there, 1, "other", &tree, &what);
            assert_eq!(good(open_with(&there, "other"), &what).info().bytes_packed, load(&there).len() as u64);
            remove_all(there.parent().unwrap()).unwrap();
        });
    }
    // A file on a disk is another matter: nobody has said that it is to become an archive.
    let own = s.join("own.furl");
    save(&own, b"");
    fails(keep(&own, &folder, &at_level(Level::Fast)), Errc::InvalidArgument, "an empty file");
    assert!(load(&own).is_empty());
}

/// Whoever only reads hears of a connection that is lost, and never that anything is damaged. That comes soon, wherever it happens.
#[test]
fn a_line_that_breaks_while_somebody_reads() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, o) = (Scratch::new("reads"), at_level(Level::Balanced));
    let (archive, mut desk) = (s.join("there.furl"), Desk::new(s.join("in"), "reads"));
    some_files(&desk.folder, &mut desk.c, 12, 600_000);
    let tree = desk.settle();
    good(keep(&archive, &desk.folder, &o), "a version");
    let read = |far: &Path, to: &Path| -> Result<()> {
        let a = open_with(far, "")?;
        let r = a.extract_all(to)?;
        assert!(r.skipped.is_empty(), "{:?}", r.skipped);
        a.check().map(|_| ())
    };
    let on = |breaks: Option<usize>, what: &str| {
        let (far, to) = (s.fresh().join("far.furl"), s.fresh());
        let line = Line::to(io::File::open(&archive).unwrap());
        let at = Mounted::new(
            &far,
            line.breaks(breaks.unwrap_or(usize::MAX), Gets::Nowhere, breaks.is_some_and(|at| at % 2 == 0)),
        );
        let r = read(&far, &to);
        if let Err(e) = &r {
            assert_eq!((e.code, &e.detail[..], &e.path), (Errc::Io, DEAD, &far), "{what}");
        }
        // what is there by then is right
        let there = look(&to);
        there
            .iter()
            .filter(|(_, x)| !x.folder)
            .for_each(|(name, x)| assert!(tree[name].data == x.data, "{what}: {name}"));
        (r, at.line.asked().len(), there.len())
    };
    let (r, count, files) = on(None, "all of it");
    good(r, "all of it");
    assert_eq!(files, tree.len());
    let cases: Vec<usize> = (0..count).collect();
    side_by_side(&cases, |&at| {
        assert!(on(Some(at), &format!("request {at} of {count}")).0.is_err(), "{at} of {count}")
    });
}

/// As soon as the connection is lost, whatever else the job does is of no use. So it ends, and does not pack all the rest first.
#[test]
fn nobody_goes_on_for_nothing() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let (s, mut c) = (Scratch::new("for-nothing"), Content::new("for-nothing"));
    let (folder, there, far) = (s.join("in"), s.join("there.furl"), s.join("far.furl"));
    save(folder.join("large.txt"), c.make(Kind::Text, 32_000_000));
    for level in [Level::Balanced, Level::Maximum] {
        save(&there, b"");
        // the first request is the header, and the second one brings the first block
        let at = Mounted::to_change(&far, &there, |line| line.breaks(1, Gets::Nowhere, false));
        let last = Mutex::new([0; 2]);
        let seen = |p: &Progress| *last.lock().unwrap() = [p.bytes_done, p.bytes_total];
        let o = CreateOptions { threads: 2, ..at_level(level) };
        let r = snapshot(&far, &inputs_in(&folder), &o, Some(&seen), &never());
        drop(at);
        assert_eq!(r.unwrap_err().detail, DEAD, "{level:?}");
        let [done, total] = last.into_inner().unwrap();
        println!("{level:?}: {done} of {total} bytes were packed");
        assert!(total == 32_000_000 && done < total / 2, "{level:?}: {done} of {total} bytes were packed");
    }
}

/// Over there comes the same as here, bit for bit, but for what says when it was made. That goes for the first version, and for those behind it.
#[test]
fn the_same_as_on_this_pc() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let (s, o) = (Scratch::new("same-there"), at_level(Level::Balanced));
    let mut desk = Desk::new(s.join("in"), "same-there");
    some_files(&desk.folder, &mut desk.c, 20, 200_000);
    // Of a file that was younger than two seconds nobody knows whether it still changed, so the next version reads it again. On a busy PC that went for one of the two archives and not for the other.
    for p in desk.files() {
        desk.touch(&p);
    }
    let big = desk.c.make(Kind::Mixed, 5_000_000);
    desk.write(&desk.folder.join("big.dat"), &big);
    let (here, there, far) = (s.join("here.furl"), s.join("there.furl"), s.join("far.furl"));
    save(&there, b"");
    let payloads = |archive: &Path| -> Vec<(u64, u64, u64)> {
        let c = Container::open(archive, "", &never()).unwrap_or_else(|_| panic!("open"));
        c.index.groups.iter().map(|g| (g.start, g.at, g.size)).collect()
    };
    for round in 1..=3 {
        let tree = desk.settle();
        a_moment_later(); // or a file could be newer than one of them and older than the other
        let made = good(keep(&here, &desk.folder, &o), "here");
        let at = Mounted::to_change(&far, &there, |line| line.slow());
        let r = good(keep(&far, &desk.folder, &o), "there");
        drop(at);
        let read = |r: &Stats| r.version.as_ref().unwrap().read;
        assert_eq!(read(&r), read(&made), "version {round}");
        assert_eq!((r.files, r.bytes_in), (made.files, made.bytes_in));
        is_as_it_was(&s, &there, round, "", &tree, "there");
        let (a, b) = (payloads(&here), payloads(&there));
        assert_eq!(a, b, "version {round}");
        let [one, two] = [&here, &there].map(load);
        assert!(one.len().abs_diff(two.len()) < 20, "{} and {} bytes", one.len(), two.len());
        for (_, at, size) in a {
            let place = at as usize..(at + size) as usize;
            assert!(one[place.clone()] == two[place], "version {round}: other contents");
        }
        for _ in 0..6 {
            desk.work();
        }
    }
}

/// What an earlier version has is compared with the files that have changed, and in the end the new version is read back. Both take the same parts of the archive, which come through the network only once.
#[test]
fn nothing_comes_twice() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let (s, o) = (Scratch::new("once"), at_level(Level::Balanced));
    let (there, mut desk) = (s.join("there.furl"), Desk::new(s.join("in"), "once"));
    some_files(&desk.folder, &mut desk.c, 30, 400_000);
    desk.settle();
    good(keep(&there, &desk.folder, &o), "the first one");
    let c = Container::open(&there, "", &never()).unwrap_or_else(|_| panic!("open"));
    let payloads: Vec<_> = c.index.groups.iter().map(|g| g.at..g.at + g.size).collect();
    drop(c);
    // all of them have another date, and some are different
    for (i, file) in desk.files().into_iter().enumerate() {
        let mut data = load(&file);
        if i % 3 == 0 {
            data.extend(b"and something new");
        }
        desk.write(&file, data);
    }
    let tree = desk.settle();
    let at = Mounted::to_change(&s.join("far.furl"), &there, |line| line);
    good(keep(&at.path, &desk.folder, &o), "the second one");
    let mut read = BTreeMap::new();
    for request in at.line.asked() {
        if let Request::Read(at, n) = request
            && payloads.iter().any(|p| p.contains(&at))
        {
            *read.entry((at, n)).or_insert(0) += 1;
        }
    }
    let twice: Vec<_> = read.iter().filter(|x| *x.1 > 1).collect();
    assert!(read.len() > 10 && twice.is_empty(), "{} of {} parts: {twice:?}", twice.len(), read.len());
    drop(at);
    is_as_it_was(&s, &there, 2, "", &tree, "the second one");
}

/// Nobody on this PC can keep others from changing an archive that lies elsewhere. If somebody has done so all the same, his version is not written over.
#[test]
fn somebody_else_was_quicker() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let (s, o) = (Scratch::new("quicker"), at_level(Level::Fast));
    let past = Past::new(&s, "quicker", 2, &o);
    // what he makes of it: another version, or one less
    let (another, less) = (s.join("another.furl"), s.join("less.furl"));
    for archive in [&another, &less] {
        save(archive, &past.bytes);
    }
    let more = s.fresh();
    save(more.join("theirs.txt"), "something else");
    good(keep(&another, &more, &o), "another version");
    good(drop_versions(&less, &[1], &o), "one less");
    let on = |meanwhile: Option<(usize, PathBuf)>| {
        let folder = s.fresh();
        let there = folder.join("there.furl");
        save(&there, &past.bytes);
        let at = Mounted::to_change(&folder.join("far.furl"), &there, |line| match meanwhile {
            // only the pages, as that is what this is about
            Some((at, by)) => {
                line.meanwhile(at, move |file| file.write_at(PAGE as u64, &load(&by)[PAGE..FRONT]).unwrap())
            }
            None => line,
        });
        let r = keep(&at.path, &past.desk.folder, &o);
        (r, at.line.asked(), there)
    };
    let (r, all, _) = on(None);
    good(r, "alone");
    let page = all.iter().position(is_page).unwrap();
    // the first time somebody only asks whether there is anything at all
    let looks: Vec<usize> = (0..page).filter(|i| all[*i] == Request::Read(PAGE as u64, 2 * PAGE)).collect();
    let [_, first, last] = looks[..] else { panic!("{looks:?}") };
    let mut seen = 0;
    for by in [&another, &less] {
        for at in first + 1..=last {
            let (r, _, there) = on(Some((at, by.clone())));
            let what = format!("request {at}, {}", by.display());
            let e = r.expect_err(&what);
            assert!(e.detail.contains("changed while Furl was working"), "{what}: {e:?}");
            assert!(load(&there)[PAGE..FRONT] == load(by)[PAGE..FRONT], "{what}: their page is gone");
            seen += 1;
        }
    }
    assert!(seen > 10, "{seen}");
}

/// Files here have nothing to do with an archive that only has the same path, and archives that keep no versions can be read there, but not changed.
#[test]
fn what_else_there_is() {
    if is_done_already() {
        return;
    }
    let _alone = alone();
    let (s, o) = (Scratch::new("else"), at_level(Level::Fast));
    let folder = s.join("in");
    save(folder.join("a.txt"), "something ".repeat(1000));
    // It would leave itself out if it lay there, and the files that come out would not take its place.
    let (path, there) = (folder.join("a.furl"), s.join("there.furl"));
    save(&path, "a file that is called like this");
    save(&there, b"");
    let tree = look(&folder);
    let at = Mounted::to_change(&path, &there, |line| line);
    let r = good(snapshot(&path, &inputs_in(&folder), &o, NO_PROGRESS, &never()), "a version");
    assert_eq!((r.files, r.archive), (2, path.clone()));
    save(&path, "another one");
    let (a, to) = (good(open_with(&path, ""), "open"), s.fresh());
    assert!(good(a.extract_all(&to), "to another folder").skipped.is_empty());
    same(&look(&to), &tree, "to another folder");
    // that path leads to the archive now
    let r = good(a.extract_all(&folder), "over what is there");
    assert!(r.skipped.len() == 1 && r.skipped[0].reason.detail.contains("isn't on this PC"), "{:?}", r.skipped);
    assert_eq!(load(&path), b"another one");
    drop((a, at));
    is_as_it_was(&s, &there, 1, "", &tree, "over there");

    for name in ["b.furl", "b.zip"] {
        let (there, far) = (s.join(name), s.join(format!("far {name}")));
        good(pack(&there, &folder, &o), name);
        let before = load(&there);
        let at = Mounted::to_change(&far, &there, |line| line);
        let to = s.fresh();
        good(open_with(&far, "").and_then(|a| a.check().and_then(|_| a.extract_all(&to))), name);
        same_files(&files_in(&to), &files_in(&folder), name);
        let request = UpdateRequest { add: vec![input("Cargo.toml", "one more")], ..Default::default() };
        for r in [keep(&far, &folder, &o), change(&far, &request, &o)] {
            assert!(matches!(r.unwrap_err().code, Errc::InvalidArgument), "{name}");
        }
        let e = fails(pack(&far, &folder, &o), Errc::Unsupported, name);
        assert!(e.detail.contains("isn't on this PC"), "{name}: {e}");
        drop(at);
        assert!(load(&there) == before && !far.exists(), "{name}");
    }
}
