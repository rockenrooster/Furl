//! Long random histories: a folder changes, versions are added and deleted, contents go and come back in another shape, jobs are cancelled and bytes of the archive turn. The test keeps its own copy of every file of every version, and after each step what comes
//! out of the archive has to be that, byte by byte. After a mistake, `FURL_SEED` and the name of the test repeat it, and the story says what led to it.
//!
//! `large_files_made_of_others`, `contents_that_come_back` and the others try one thing at a time. Here all of it comes together: what only hurts if versions have gone before, and then others, is hardly ever found in another way. Furl 1.5.0 to 1.7.1 damaged files like that.
use super::*;

/// What somebody has in an archive.
struct Past {
    s: Scratch,
    archive: PathBuf,
    folder: PathBuf,
    c: Content,
    password: String,
    now: Files,
    /// Contents that there have been at any time. They come back in other files, packed or as they are.
    seen: Vec<Vec<u8>>,
    versions: BTreeMap<u32, Files>,
    /// The number of the newest one that there has been.
    last: u32,
    time: u64,
    story: String,
    /// How often something has happened, to see that the test still says something.
    counts: BTreeMap<&'static str, usize>,
}
const STAYS: &str = "0 stays.z";
const DISK: &str = "disk.img";
const BLOCK: usize = 4096;
impl Past {
    fn new(name: &str, password: &str) -> Self {
        let s = Scratch::new("histories");
        let (archive, folder) = (s.join("a.furl"), s.join("in"));
        fs::create_dir_all(&folder).unwrap();
        let mut past = Self {
            s,
            archive,
            folder,
            c: Content::new(name),
            password: password.into(),
            now: Files::new(),
            seen: Vec::new(),
            versions: BTreeMap::new(),
            last: 0,
            time: YEAR_2020,
            story: format!("history {name}"),
            counts: BTreeMap::new(),
        };
        // One packed file always stays, the first one. Nobody foretells how it was packed, so its notes take room, and when others go they move to where the contents of these were.
        let content = past.c.make(Kind::Text, 700_000);
        let packed = past.pack(&content, Some(4));
        past.write(STAYS, packed);
        for i in 0..4 {
            let size = 66_000 + past.c.rng.below(100_000);
            let content = past.c.make(Kind::Text, size);
            let packed = past.pack(&content, None);
            past.write(&format!("{i}.z"), packed);
            past.seen.push(content);
        }
        for _ in 0..5 {
            past.change();
        }
        past
    }
    fn count(&mut self, what: &'static str) {
        *self.counts.entry(what).or_default() += 1;
    }
    fn tell(&mut self, what: &str) {
        self.story += "; ";
        self.story += what;
    }
    fn write(&mut self, name: &str, data: Vec<u8>) {
        let path = self.folder.join(name);
        save(&path, &data);
        // some are read again because they may have changed a moment ago, and others are not
        if !self.c.rng.one_in(4) {
            self.time += 600_000_000;
            io::set_folder_times(&path, self.time).unwrap();
        }
        if data.len() < 2 << 20 {
            self.seen.push(data.clone());
        }
        self.now.insert(name.into(), data);
    }
    fn pack(&mut self, data: &[u8], surprise: Option<usize>) -> Vec<u8> {
        let rng = &mut self.c.rng;
        let packer = match surprise {
            Some(_) => Packer { surprise, ..Packer::usual(3) },
            None => Packer::any(rng),
        };
        let (stream, wrap) = (packer.pack(data, rng), *rng.pick(&Wrap::ALL));
        wrap.around(&stream, data, rng)
    }
    fn name(&mut self) -> String {
        format!("{}{}", self.c.rng.pick(&["", "a/", "a/b/"]), self.c.rng.below(30))
    }
    fn a_file(&mut self) -> Option<String> {
        let names: Vec<&String> = self.now.keys().filter(|x| *x != STAYS).collect();
        if names.is_empty() { None } else { Some(self.c.rng.pick(&names).to_string()) }
    }
    /// Mostly more than a piece that has a fingerprint, which takes 64 KB.
    fn size(&mut self) -> usize {
        match self.c.rng.below(4) {
            0 => self.c.rng.size(60_000),
            1 | 2 => 66_000 + self.c.rng.below(150_000),
            _ => 200_000 + self.c.rng.below(500_000),
        }
    }
    /// Something happens in the folder.
    fn change(&mut self) {
        let (how, name) = (self.c.rng.below(16), self.name());
        // the names of folders are no numbers
        let Some(old) = self.a_file().filter(|_| how > 1) else {
            let size = self.size();
            let data = self.c.any(size);
            self.tell(&format!("{name} is new, {size} bytes"));
            return self.write(&name, data);
        };
        match how {
            2..=4 => {
                let mut data = self.now[&old].clone();
                for _ in 0..1 + self.c.rng.below(4) {
                    let (at, n) = (self.c.rng.below(data.len() + 1), *self.c.rng.pick(&[1, 20, 300, 5000, 70_000]));
                    let end = (at + n).min(data.len());
                    let more = self.c.any(n);
                    match self.c.rng.below(4) {
                        0 => drop(data.splice(at..at, more)),
                        1 => drop(data.drain(at..end)),
                        2 => data[at..end].copy_from_slice(&more[..end - at]),
                        _ => data.extend(more),
                    }
                }
                self.tell(&format!("{old} has changed"));
                self.write(&old, data);
            }
            5 | 6 => {
                // packed ones more often than others
                let name = format!("{}.z", self.c.rng.below(8));
                let old = if self.now.contains_key(&name) { name } else { old };
                fs::remove_file(self.folder.join(&old)).unwrap();
                self.now.remove(&old);
                self.tell(&format!("{old} is gone"));
            }
            7 if !self.now.contains_key(&name) => {
                let to = self.folder.join(&name);
                fs::create_dir_all(to.parent().unwrap()).unwrap();
                fs::rename(self.folder.join(&old), to).unwrap(); // with its date
                let data = self.now.remove(&old).unwrap();
                self.now.insert(name.clone(), data);
                self.tell(&format!("{old} is {name} now"));
            }
            8 => {
                let data = self.now[&old].clone();
                self.tell(&format!("{name} is a copy of {old}"));
                self.write(&name, data);
            }
            9 | 10 => {
                let data = self.c.rng.pick(&self.seen).clone();
                self.tell(&format!("{name}: {} bytes are back", data.len()));
                self.write(&name, data);
            }
            11 | 12 => {
                let mut data = self.c.rng.pick(&self.seen).clone();
                if self.c.rng.one_in(2) {
                    data.extend_from_slice(self.c.rng.pick(&self.seen));
                }
                data.truncate(1 << 20);
                let surprise = if self.c.rng.one_in(2) { Some(3 + self.c.rng.below(60)) } else { None };
                let (packed, name) = (self.pack(&data, surprise), format!("{}.z", self.c.rng.below(8)));
                self.tell(&format!("{name}: {} bytes are back, packed", data.len()));
                self.write(&name, packed);
            }
            13 => {
                // what is made of others has pieces that lie in several groups
                let data = self.now[&old].clone();
                let other = self.c.rng.pick(&self.seen).clone();
                let mut data = put_together(&mut self.c, &[&data[..], &other].concat());
                data.truncate(2 << 20);
                self.tell(&format!("{name} is made of {old} and another one"));
                self.write(&name, data);
            }
            _ => self.change_disk(),
        }
    }
    /// A large file in which a few blocks are others, like the disk of a virtual PC.
    fn change_disk(&mut self) {
        let Some(mut data) = self.now.get(DISK).cloned() else {
            let mut data = Vec::new();
            for _ in 0..4 + self.c.rng.below(5) {
                let kind = *self.c.rng.pick(&[Kind::Zeros, Kind::Random, Kind::Text, Kind::Program, Kind::Packed]);
                let more = self.c.make(kind, 90 * BLOCK);
                data.extend(more);
            }
            self.tell(&format!("a disk of {} bytes", data.len()));
            return self.write(DISK, data);
        };
        let count = 1 + self.c.rng.size(40);
        for _ in 0..count {
            let at = self.c.rng.below(data.len() / BLOCK) * BLOCK;
            let kind = *self.c.rng.pick(&[Kind::Zeros, Kind::Random, Kind::Text]);
            let block = self.c.make(kind, BLOCK);
            data[at..at + BLOCK].copy_from_slice(&block);
        }
        self.tell(&format!("{count} blocks of the disk have changed"));
        self.write(DISK, data);
    }

    fn options(&mut self, highest: Level) -> CreateOptions {
        let level = match self.c.rng.below(8) {
            0 => Level::Store,
            1 | 2 => Level::Fast,
            3 => highest,
            _ => Level::Balanced,
        };
        let rng = &mut self.c.rng;
        let (threads, read_all) = (1 + rng.below(6) as u32, rng.one_in(6));
        CreateOptions { threads, read_all, prove: rng.one_in(8), password: self.password.clone(), ..at_level(level) }
    }
    /// What comes out of a version, and whether anybody says that something is missing. None if it cannot be opened.
    fn unpacked(&self, number: u32) -> Option<(Files, bool)> {
        let a = open_at(&self.archive, number, &self.password).ok()?;
        let to = self.s.fresh();
        let r = a.extract_all(&to);
        let there = files_in(&to);
        remove_all(&to).unwrap();
        Some((there, r.is_ok_and(|r| r.skipped.is_empty())))
    }
    fn is_right(&self, number: u32, what: &str) {
        let what = format!("{}; {what}, version {number}", self.story);
        let a = good(open_at(&self.archive, number, &self.password), &what);
        let to = self.s.fresh();
        let r = good(a.extract_all(&to), &what);
        assert!(r.skipped.is_empty(), "{what}: {:?}", r.skipped);
        drop(a);
        same_files(&files_in(&to), &self.versions[&number], &what);
        remove_all(&to).unwrap();
    }
    /// Nothing else is there than what there should be. `all`: looks into every version, and not only into the last one and another one.
    fn is_all_right(&mut self, all: bool) {
        let there: Vec<u32> = match open_with(&self.archive, &self.password) {
            Ok(a) => a.info().versions.iter().map(|v| v.number).collect(),
            Err(e) => panic!("{}: {e}", self.story),
        };
        assert!(there.iter().eq(self.versions.keys()), "{}: {there:?}", self.story);
        fingerprints_are_right(&self.archive, &self.password, &self.story);
        // a list with a place in it that does not belong to anything any more is as good as none, and nobody would say so
        let Remembered { mut ledger, prints, .. } = Remembered::of(&self.archive, &self.password);
        let is_lost = prints.own.drop_lost(&mut ledger.prints) || prints.scattered.drop_lost(&mut ledger.scattered);
        assert!(!is_lost, "{}: a list of fingerprints is of no use", self.story);
        let some = [*self.c.rng.pick(&there), *there.last().unwrap()];
        there.iter().filter(|n| all || some.contains(n)).for_each(|n| self.is_right(*n, "looked at"));
    }

    /// Does something to the archive twice, with other numbers of threads: what comes of it has to be the same. Random numbers are part of what is encrypted, so that is left out with a password.
    fn twice(&mut self, o: &CreateOptions, act: impl Fn(&Self, &CreateOptions) -> Result<Stats>) -> Result<Stats> {
        if !self.password.is_empty() || !self.archive.exists() || !self.c.rng.one_in(3) {
            return act(self, o);
        }
        let before = load(&self.archive);
        good(act(self, &CreateOptions { threads: 7 - o.threads, ..o.clone() }), &self.story);
        let first = Remembered::of(&self.archive, "").state;
        save(&self.archive, before);
        let r = act(self, o);
        assert!(Remembered::of(&self.archive, "").state == first, "{}: threads make a difference", self.story);
        self.count("twice");
        r
    }
    fn add(&mut self, o: &CreateOptions) {
        let o = CreateOptions { comment: format!("after {}", self.last), ..o.clone() };
        let (level, threads, all) = (o.level, o.threads, if o.read_all { ", all is read" } else { "" });
        self.tell(&format!("saved at {level:?} with {threads} threads{all}"));
        let r = self.twice(&o, |x, o| keep(&x.archive, &x.folder, o));
        let r = good(r, &self.story);
        assert!(r.skipped.is_empty(), "{}: {:?}", self.story, r.skipped);
        self.last += 1;
        assert_eq!(r.version.unwrap().number, self.last, "{}", self.story);
        self.versions.insert(self.last, self.now.clone());
        self.count("added");
    }
    /// Some that go. One stays.
    fn some_numbers(&mut self) -> Vec<u32> {
        let most = self.versions.len() - 1;
        let mut gone: Vec<u32> = match self.c.rng.below(3) {
            // as `--keep` does it
            0 => self.versions.keys().copied().take(most).collect(),
            _ => self.versions.keys().copied().filter(|_| self.c.rng.one_in(2)).collect(),
        };
        self.c.rng.shuffle(&mut gone);
        gone.truncate(most);
        gone.sort_unstable();
        gone
    }
    fn delete(&mut self, o: &CreateOptions) {
        let gone = self.some_numbers();
        if gone.is_empty() {
            return;
        }
        self.tell(&format!("without {gone:?}"));
        let r = self.twice(o, |x, o| drop_versions(&x.archive, &gone, o));
        good(r, &self.story);
        self.versions.retain(|n, _| !gone.contains(n));
        self.count("deleted");
    }
    /// Somebody cancels it. Everything is as it was then, or it was too late for that.
    fn cancel(&mut self, o: &CreateOptions) {
        let gone = if self.c.rng.one_in(2) { self.some_numbers() } else { Vec::new() };
        let (stop, delay) = (never(), Duration::from_micros(self.c.rng.size(60_000) as u64));
        let bell = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(delay);
                stop.stop();
            })
        };
        let r = match &gone[..] {
            [] => snapshot(&self.archive, &inputs_in(&self.folder), o, NO_PROGRESS, &stop),
            gone => forget(&self.archive, gone, o, NO_PROGRESS, &stop),
        };
        bell.join().unwrap();
        self.tell(&format!("cancelled after {delay:?}, without {gone:?}: {}", r.is_ok()));
        match r {
            Err(e) => assert_eq!(e.code, Errc::Cancelled, "{}: {e}", self.story),
            Ok(_) if gone.is_empty() => {
                self.last += 1;
                self.versions.insert(self.last, self.now.clone());
            }
            Ok(_) => self.versions.retain(|n, _| !gone.contains(n)),
        }
        self.count("cancelled");
    }
    /// Some bytes of the archive are others. Whatever comes out is right, or somebody says that it is not, and what can still be had can be had after the next version, and after some have gone. In the end the archive is as it was.
    fn damage(&mut self, o: &CreateOptions) {
        let good_one = load(&self.archive);
        let mut bytes = good_one.clone();
        let mut places = Vec::new();
        for _ in 0..1 + self.c.rng.below(3) {
            // behind the header and the pages, which other tests are about
            let at = 3 * PAGE + self.c.rng.below(bytes.len() - 3 * PAGE);
            bytes[at] ^= 1 << self.c.rng.below(8);
            places.push(at);
        }
        save(&self.archive, &bytes);
        let story = self.story.clone();
        self.tell(&format!("damage at {places:?}"));
        let left = |x: &Self, versions: &BTreeMap<u32, Files>| -> BTreeMap<u32, Files> {
            let mut all = BTreeMap::new();
            for (n, files) in versions {
                let Some((there, is_whole)) = x.unpacked(*n) else { continue };
                for (name, data) in &there {
                    assert!(files.get(name) == Some(data), "{}: {name} in version {n} is wrong, but there", x.story);
                }
                assert!(there.len() == files.len() || !is_whole, "{}: nobody says what is missing in {n}", x.story);
                all.insert(*n, there);
            }
            all
        };
        let before = left(self, &self.versions);
        let gone = if self.c.rng.one_in(2) { self.some_numbers() } else { Vec::new() };
        let r = match &gone[..] {
            [] => keep(&self.archive, &self.folder, o),
            gone => drop_versions(&self.archive, gone, o),
        };
        self.tell(&match &r {
            Ok(_) => format!("then without {gone:?}"),
            Err(e) => format!("then without {gone:?}: {e}"),
        });
        let mut versions = self.versions.clone();
        match &r {
            Ok(r) if gone.is_empty() => {
                // the lists of the newest versions can be lost, and then this one has a number that is not the next one
                versions.insert(r.version.as_ref().unwrap().number, self.now.clone());
            }
            Ok(_) => versions.retain(|n, _| !gone.contains(n)),
            Err(e) => assert_ne!(e.code, Errc::Cancelled, "{}", self.story),
        }
        let after = left(self, &versions);
        for (n, files) in before.iter().filter(|(n, _)| versions.contains_key(n)) {
            for name in files.keys() {
                let is_there = after.get(n).is_some_and(|files| files.contains_key(name));
                assert!(is_there, "{}: {name} in version {n} was still there before", self.story);
            }
        }
        if let (Ok(r), true) = (&r, gone.is_empty()) {
            let n = r.version.as_ref().unwrap().number;
            let (new, old) = (&after[&n], before.values().next_back());
            // What has not changed is not read, so it is as good as it was before. All that was read is right.
            let missing: Vec<&String> = self.now.keys().filter(|x| !new.contains_key(*x)).collect();
            let was_there = |name: &&String| old.is_some_and(|old| old.contains_key(*name));
            assert!(!missing.iter().any(was_there), "{}: {missing:?} are missing in the new one", self.story);
            assert!(!o.read_all || missing.is_empty(), "{}: all was read, and {missing:?} are missing", self.story);
        }
        self.count(if r.is_ok() { "damaged, and goes on" } else { "damaged, and refused" });
        save(&self.archive, good_one);
        self.story = story;
    }
}

/// `groups`: how large they are, in megabytes. Small ones are needed for pieces with something from several groups in them.
fn history(name: &str, groups: Option<u64>, password: &str, highest: Level, rounds: usize) {
    let _alone = alone();
    let _small = groups.map(SmallGroups::of);
    start(); // or nobody would know yet
    // where the archive lies makes little difference for what happens here
    let rounds = if elsewhere::is_everywhere() { rounds.div_ceil(3) } else { rounds };
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for round in 0..rounds {
        let mut past = Past::new(&format!("{name} {round}"), password);
        for _ in 0..12 {
            for _ in 0..past.c.rng.below(5) {
                past.change();
            }
            let o = past.options(highest);
            a_moment_later();
            match past.c.rng.below(8) {
                _ if past.versions.is_empty() => past.add(&o),
                0 => past.cancel(&o),
                1 => past.damage(&o),
                2..=4 if past.versions.len() > 1 => past.delete(&o),
                _ => past.add(&o),
            }
            let all = past.c.rng.one_in(4);
            past.is_all_right(all);
        }
        past.is_all_right(true);
        let is_scattered = !Remembered::of(&past.archive, password).ledger.scattered.is_empty();
        if is_scattered {
            past.count("has pieces that lie apart");
        }
        past.counts.iter().for_each(|(what, n)| *counts.entry(what).or_default() += n);
    }
    println!("{counts:?}");
    assert!(counts["added"] > rounds && (rounds == 1 || counts["deleted"] > 0), "this says nothing");
}
#[test]
fn histories_in_one_group_each() {
    history("usual", None, "", Level::Maximum, or_long(3, 60));
}
#[test]
fn histories_in_small_groups() {
    history("small", Some(1), "", Level::Maximum, or_long(3, 60));
}
#[test]
fn histories_with_a_password() {
    history("locked", Some(2), "secret", Level::Fast, or_long(3, 60));
}
#[test]
fn histories_at_the_highest_level() {
    history("ultra", Some(2), "", Level::Ultra, or_long(2, 40));
}
