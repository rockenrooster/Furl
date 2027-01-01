//! Whether an archive is still what was written, a bit at a time: what the backups in folders get every month.
use std::collections::BTreeMap as Map;

use furl_engine::archive::ledger::pieces_of;

use super::*;

/// What people hear of it: files that are lost, and what is wrong with the archive itself.
type Heard = std::result::Result<(BTreeSet<PathBuf>, String), Errc>;
/// As far as it gets. What is known goes into `known`, and with `most` it is interrupted after so many groups.
fn go_on(archive: &Path, known: &mut KnownGroups, most: usize) -> Result<Rechecked> {
    let (stop, mut count, before) = (StopToken::new(), 0, known.clone());
    let mut done = |number, is_good| {
        assert!(known.insert(number, is_good).is_none(), "a group that is known is read again");
        count += 1;
        if count == most {
            stop.stop();
        }
    };
    furl_engine::recheck(archive, &before, &mut done, NO_PROGRESS, &stop)
}
fn heard(r: Result<Rechecked>) -> Heard {
    let r = r.map_err(|e| e.code)?;
    Ok((r.damaged.into_iter().map(|x| x.path).collect(), r.flaw))
}
/// The same from a test that unpacks every file of every version.
fn by_unpacking(archive: &Path) -> Heard {
    let a = open_with(archive, "").map_err(|e| e.code)?;
    let flaw = a.info().flaw.clone();
    if !flaw.is_empty() {
        return Ok((BTreeSet::new(), flaw));
    }
    Ok((a.check_all().into_iter().collect(), flaw))
}
trait CheckAll {
    fn check_all(&self) -> Vec<PathBuf>;
}
impl CheckAll for Box<dyn Archive> {
    fn check_all(&self) -> Vec<PathBuf> {
        let r = good(self.test_with_threads(2, NO_PROGRESS, &never()), "a test");
        r.skipped.into_iter().map(|x| x.path).collect()
    }
}
/// Several groups of all kinds: what can't be made smaller, text, tables, copies of what other groups have, and files that change from version to version.
fn with_many_groups(s: &Scratch, name: &str) -> (PathBuf, PathBuf, Content) {
    let (mut c, folder) = (Content::new(name), s.join(format!("{name}/in")));
    let archive = s.join(format!("{name}.furl"));
    for i in 0..3 {
        save(folder.join(format!("noise {i}.bin")), c.make(Kind::Random, 700_000));
        save(folder.join(format!("text {i}.txt")), c.make(Kind::Text, 900_000));
    }
    some_files(&folder.join("small"), &mut c, 12, 30_000);
    // only the first version has this one, so it leaves a gap
    save(folder.join("gone.bin"), c.make(Kind::Random, 1_500_000));
    good(keep(&archive, &folder, &at_level(Level::Balanced)), "the first version");
    fs::remove_file(folder.join("gone.bin")).unwrap();
    for i in 0..3 {
        // most of it is there already, in other groups
        let (mut text, noise) = (load(folder.join("text 0.txt")), load(folder.join(format!("noise {i}.bin"))));
        text.splice(1000..1000, c.make(Kind::Text, 300_000));
        save(folder.join("text 0.txt"), text);
        save(folder.join(format!("again {i}.bin")), [&noise[200_000..], &c.make(Kind::Random, 300_000)].concat());
        good(keep(&archive, &folder, &at_level(Level::Balanced)), "another version");
    }
    (archive, folder, c)
}
fn groups_of(archive: &Path) -> Vec<Group> {
    Container::open(archive, "", &never()).unwrap_or_else(|_| panic!("open")).index.groups
}

/// A damaged byte anywhere: this says the same as a test that unpacks everything, and so it does if it is interrupted in front of that place, or behind it.
#[test]
fn a_round_finds_what_a_test_finds() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let s = Scratch::new("round finds");
    let (archive, ..) = with_many_groups(&s, "all");
    let (bytes, groups) = (load(&archive), groups_of(&archive));
    assert!(groups.len() > 5 && groups.iter().any(|g| g.far_copies().next().is_some()), "{} groups", groups.len());
    let mut known = KnownGroups::new();
    let r = good(go_on(&archive, &mut known, usize::MAX), "a good archive");
    assert!(r.damaged.is_empty() && r.flaw.is_empty() && r.bad == 0 && r.size == r.read && r.size > 2_000_000);
    assert!(known.len() == groups.len() && known.values().all(|x| *x));

    let mut places: Vec<(String, usize)> = Vec::new();
    for (k, g) in groups.iter().enumerate() {
        // one place in the first block, one in the last, and one in between
        for (b, block) in [0, g.blocks.len() / 2, g.blocks.len() - 1].map(|b| (b, &g.blocks[b])) {
            let name = format!("group {k}, block {b} ({:?})", block.codec);
            places.push((name, (g.at + block.at) as usize + block.size as usize / 2));
        }
    }
    let end_of_groups = groups.iter().map(|g| (g.at + g.size) as usize).max().unwrap();
    places.extend(
        [("header", 30), ("one page", PAGE + 40), ("the other page", 2 * PAGE + 40)].map(|x| (x.0.into(), x.1)),
    );
    let mut rng = Rng::new("places of a round");
    places.extend((0..25).map(|_| ("anywhere".into(), 3 * PAGE + rng.below(bytes.len() - 3 * PAGE))));
    places.extend((0..8).map(|_| {
        (
            "a list".into(),
            end_of_groups.min(bytes.len() - 1) + rng.below(bytes.len() - end_of_groups.min(bytes.len() - 1)),
        )
    }));
    let bad = s.join("bad.furl");
    let mut found = Map::new();
    for (i, (name, at)) in places.iter().enumerate() {
        let mut b = bytes.clone();
        b[*at] ^= 0x10;
        save(&bad, &b);
        let (what, expected) = (format!("{name}, at {at}"), by_unpacking(&bad));
        assert_eq!(heard(go_on(&bad, &mut KnownGroups::new(), usize::MAX)), expected, "{what}");
        // one group at a time, and the rest at once from some place on
        let (mut known, mut times) = (KnownGroups::new(), 0);
        let last = loop {
            match go_on(&bad, &mut known, if times < i % 9 { 1 } else { usize::MAX }) {
                Err(e) if e.code == Errc::Cancelled => times += 1,
                last => break last,
            }
        };
        assert_eq!(heard(last), expected, "{what}, interrupted {times} times");
        *found.entry(expected.is_ok_and(|x| x.0.is_empty() && x.1.is_empty())).or_insert(0) += 1;
    }
    // or this would compare nothing with nothing
    assert!(found[&false] > places.len() / 2, "{found:?}");
}
/// Versions come and go while a round takes days: what is new is read, what was moved is read again, and then it is over.
#[test]
fn a_round_while_versions_come_and_go() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let s = Scratch::new("round goes on");
    let (archive, folder, mut c) = with_many_groups(&s, "goes on");
    let mut known = KnownGroups::new();
    let size = |known: &KnownGroups, groups: &[Group]| (known.len(), groups.len());
    assert_eq!(go_on(&archive, &mut known, 3).unwrap_err().code, Errc::Cancelled);
    assert_eq!(known.len(), 3);

    save(folder.join("more.bin"), c.make(Kind::Random, 2_500_000));
    good(keep(&archive, &folder, &at_level(Level::Fast)), "one more");
    let (before, groups) = (known.clone(), groups_of(&archive));
    let r = good(go_on(&archive, &mut known, usize::MAX), "the rest");
    assert!(r.bad == 0 && r.read < r.size && before.keys().all(|x| known.contains_key(x)));
    assert_eq!(size(&known, &groups), (groups.len(), groups.len()));
    // all of it is known now
    let r = good(go_on(&archive, &mut known, usize::MAX), "nothing is left");
    assert_eq!((r.read, r.bad), (0, 0));

    // the first versions go, so others are packed once more or move into the gaps
    // but for those that only consist of copies
    let places = |groups: &[Group]| {
        groups.iter().filter(|g| g.size != 0).map(|g| (g.start, g.at, g.size)).collect::<BTreeSet<_>>()
    };
    good(drop_versions(&archive, &[1, 2, 3, 4], &at_level(Level::Fast)), "forget");
    let now = groups_of(&archive);
    let moved = places(&now).difference(&places(&groups)).count();
    assert!(moved > 0, "nothing has moved, so this tests nothing");
    let (mut again, was) = (known.clone(), load(&archive));
    good(go_on(&archive, &mut again, usize::MAX), "what has moved");
    assert!(again.len() - known.len() >= moved, "{} read again, and {moved} were moved", again.len() - known.len());
    // a copy that went wrong is found, although that group had been read before
    for g in now.iter().filter(|g| g.size != 0 && !places(&groups).contains(&(g.start, g.at, g.size))) {
        let mut b = was.clone();
        // it may lie in several gaps
        let piece = pieces_of(g, false).max_by_key(|x| x.size).unwrap();
        b[(piece.at + piece.size / 2) as usize] ^= 1;
        save(&archive, &b);
        let r = good(go_on(&archive, &mut known.clone(), usize::MAX), "a bad copy");
        assert_eq!((r.bad, heard(Ok(r))), (1, by_unpacking(&archive)), "{g:?}");
    }
}
/// A place that the disk refuses is damage. But if the drive has gone that says nothing about the archive, and it goes on when the drive is back.
#[test]
fn a_round_on_a_failing_disk() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let s = Scratch::new("round fails");
    let (archive, ..) = with_many_groups(&s, "fails");
    let groups = groups_of(&archive);
    let g = &groups[3];
    let at = g.at + g.size / 2;
    for past in [false, cfg!(windows)] {
        let there = if past { s.join("there.furl") } else { archive.clone() };
        let look = |known: &mut KnownGroups| {
            if past {
                #[cfg(windows)]
                mount(&there, good(io::past_the_cache(&archive), "past the cache"));
            }
            go_on(&there, known, usize::MAX)
        };
        let disk = |places| BadDisk { file: archive.clone(), places, code: BAD_SECTOR, ..BadDisk::default() };
        let sector = at..at + 512;
        pretend_bad(disk(vec![sector]));
        let r = look(&mut KnownGroups::new());
        repair(&archive);
        let r = good(r, "a bad place");
        assert!(r.bad == 1 && !r.damaged.is_empty(), "past the cache {past}: {r:?}");

        // after a while nothing can be read any more
        let later = Some((40, 0..u64::MAX));
        pretend_bad(BadDisk { code: GONE, later, ..disk(Vec::new()) });
        let mut known = KnownGroups::new();
        let e = look(&mut known).unwrap_err();
        repair(&archive);
        assert!(!matches!(e.code, Errc::Corrupt | Errc::Cancelled), "{e:?}");
        assert!(!known.is_empty() && known.values().all(|x| *x), "{known:?}");
        let r = good(look(&mut known), "it is back");
        assert!(r.bad == 0 && r.damaged.is_empty() && r.read < r.size && known.len() == groups.len());
    }
    unmount(&s.join("there.furl"));
}
/// What somebody else has written down, or nobody: numbers that mean nothing change nothing.
#[test]
fn a_round_with_nonsense_in_front_of_it() {
    let _alone = alone();
    let _small = SmallGroups::of(1);
    let s = Scratch::new("round nonsense");
    let (archive, ..) = with_many_groups(&s, "nonsense");
    let mut known: KnownGroups = (0..1000).map(|i| (i * 7919, i % 2 == 0)).collect();
    let r = good(go_on(&archive, &mut known, usize::MAX), "nonsense");
    assert!(r.read == r.size && r.bad == 0 && r.damaged.is_empty());
}
