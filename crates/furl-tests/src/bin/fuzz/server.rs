//! The backup server, and somebody who has taken over a PC: new versions that drop, change or renumber old ones, sheets that lie, requests in any order, cut off, too large, and two connections at once. Then the other way round, a PC and a
//! server that says what it wants. And in between them the service of a PC, which reads a backup for a window: that one can ask for anything, and the server can answer anything.
//!
//! Whatever comes from the network: all versions that were there before are what they were, nothing else in the folder of the server has changed, and the server can take out again whatever it has accepted.
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use furl_backup::{Ask, Link, MOST_DATA, Pc, Server, meet, pages_of};
use furl_engine::archive::ledger::{FIRST_DATA, Ledger, PAGE, Sheet};
use furl_engine::base::hash::hash_leaf;
use furl_engine::base::memory;
use furl_engine::*;
use furl_tests::server::{Forged, Parcel, Rogue, Served, Wants, line, pass_at, serve_at};
use furl_tests::{Quietly, Rng, SmallGroups, files_in, open_with, save};

use crate::damage::{below, odd_number, spoil_bytes};
use crate::desk::Desk;
use crate::versions::{Diary, Known, check_versions, versions_in};
use crate::watch::{begin_case, check, clear, count, end_case, full, note, options, print_tally, run_cases};

/// An archive as the server has it, and one more version.
struct Base {
    before: Vec<u8>,
    known: Known,
    honest: Forged,
}
struct Stage {
    /// Of the server, with a folder for the PC and one for another PC.
    root: PathBuf,
    pc: PathBuf,
    archive: PathBuf,
    /// For the PC itself, and what it wants to save.
    own: PathBuf,
    diary: Diary,
    bases: Vec<Base>,
}

pub fn run(seconds: f64) {
    let desk = Desk::new();
    let mut rng = Rng::from(options().seed);
    let root = desk.more.join("server");
    let (pc, own) = (root.join("pc"), desk.more.join("own"));
    let mut bases = Vec::new();
    let mut diary = Diary::new(&desk, &mut rng);
    for i in 0..5 {
        let _small = (i % 2 == 1).then(|| SmallGroups::of(1));
        diary = Diary::new(&desk, &mut rng);
        for _ in 0..1 + i {
            check(diary.snapshot().is_ok(), "a version cannot be made");
            diary.change();
        }
        // in the middle, and the newest one
        if i > 2 {
            check(diary.forget(&[if i == 3 { 2 } else { 5 }]).is_ok(), "a version does not go");
        }
        let (before, after) = (fs::read(&desk.archive).unwrap(), desk.more.join("after.furl"));
        fs::write(&after, &before).unwrap();
        let Some(known) = check_versions(&desk.archive) else { return };
        check(diary.snapshot_of(&after).is_ok(), "one more version cannot be made");
        bases.push(Base { before, known, honest: Forged::new(&desk.archive, &after) });
        fs::remove_file(after).unwrap();
    }
    let stage = Stage { archive: pc.join("Files.furl"), root, pc, own, diary, bases };
    run_cases("server", seconds, |rng| {
        clear(&stage.root);
        let b = rng.below(stage.bases.len());
        let base = &stage.bases[b];
        note(format!("archive {b}"));
        fs::create_dir_all(&stage.pc).unwrap();
        fs::write(&stage.archive, &base.before).unwrap();
        save(stage.root.join("another/Files.furl"), &stage.bases[0].before);
        memory::trim();
        begin_case();
        match rng.below(12) {
            10 | 11 => stage.a_window(base, rng),
            0..=5 => stage.a_forged_version(base, rng),
            6 | 7 => stage.any_requests(base, rng),
            8 => stage.a_line_that_breaks(base, rng),
            _ => stage.a_server_that_lies(rng),
        }
        end_case();
        let other = fs::read(stage.root.join("another/Files.furl")).unwrap();
        check(other == stage.bases[0].before, "the archive of another PC has changed");
        let names: Vec<String> = files_in(&stage.root).into_keys().collect();
        let is_ours = |x: &String| x == "another/Files.furl" || x.starts_with("pc/") && !x["pc/".len()..].contains('/');
        check(names.iter().all(is_ours), format!("there is something else: {names:?}"));
    });
    clear(&stage.root);
    print_tally();
}

impl Stage {
    /// What Furl has made, with some of it changed so that every checksum is right. The server may take it, but only if all that was there is as it was.
    fn a_forged_version(&self, base: &Base, rng: &mut Rng) {
        let mut forged = base.honest.copy();
        let spoils = rng.below(3);
        (0..spoils).for_each(|_| spoil_version(&mut forged, rng));
        let mut parcel = forged.put_together();
        let more = if spoils == 0 { rng.below(3) } else { rng.below(2) };
        (0..more).for_each(|_| spoil_parcel(&mut parcel, rng));
        let page = if rng.one_in(8) {
            note("something else on the page");
            parcel.page_with(|page| {
                let mut bytes = page.to_vec();
                spoil_bytes(&mut bytes, rng);
                bytes.resize(PAGE, 0);
                page.copy_from_slice(&bytes);
            })
        } else {
            parcel.page()
        };
        let mut is_honest = spoils + more == 0 && page == parcel.page();
        let mut rogue = Rogue::new(&self.pc);
        let begun = rogue.try_to(Ask::Begin, b"Files");
        check(begun.is_ok(), format!("the server does not take a good archive: {begun:?}"));
        let mut sent = rogue.add(parcel.from, &parcel.data);
        if rng.one_in(10) {
            // the page does not know of that, so it cannot count
            note("some more of it");
            is_honest = false;
            sent = sent.and_then(|()| rogue.add(parcel.from + parcel.data.len() as u64, &[7; 100]));
        }
        check(sent.is_ok(), format!("the server does not take what comes next: {sent:?}"));
        let done = rogue.try_to(Ask::Commit, &page);
        if let Err(why) = &done {
            check(why.contains("All earlier versions are unchanged."), format!("another reason: {why}"));
        }
        _ = rogue.hang_up();
        count(if done.is_ok() { "a version is taken" } else { "a version is refused" });
        check(done.is_ok() || !is_honest, format!("an honest version is refused: {done:?}"));
        self.all_is_as_it_was(base, done.is_ok());
        if done.is_ok() {
            self.the_server_goes_on(base, rng, is_honest);
        }
    }
    /// The archive has all versions that were there, and one more if one was `taken`.
    fn all_is_as_it_was(&self, base: &Base, taken: bool) -> Known {
        let now = fs::read(&self.archive).unwrap();
        if !taken {
            check(now == base.before, "the archive is not what it was, to the last byte");
            return base.known.clone();
        }
        // nothing in front of the end has changed but one of the pages
        let same = |from: usize, to: usize| now.get(from..to) == Some(&base.before[from..to]);
        let pages = [same(PAGE, 2 * PAGE), same(2 * PAGE, 3 * PAGE)];
        check(same(0, PAGE) && pages[0] != pages[1], "the header or both pages have changed");
        check(same(FIRST_DATA as usize, base.before.len()), "something old has changed");
        let there =
            open_with(&self.archive, "").map(|a| a.info().versions.iter().map(|v| v.number).collect::<Vec<u32>>());
        check(there.as_ref().is_ok_and(|x| x.len() == base.known.len() + 1), format!("other versions: {there:?}"));
        let mut known = Known::new();
        for (&number, files) in &base.known {
            let r = open_version(&self.archive, "", number, &StopToken::new());
            let is_same = r.as_ref().is_ok_and(|a| crate::versions::list_of(&**a) == *files && a.check().is_ok());
            check(is_same, format!("version {number} is not what it was: {}", full(&r.err())));
            known.insert(number, files.clone());
        }
        known
    }
    /// Whatever a PC has got into its archive, the server can take it out again, and all others are still there. Or it takes out another one.
    fn the_server_goes_on(&self, base: &Base, rng: &mut Rng, is_honest: bool) {
        let o = CreateOptions { threads: options().threads, ..Default::default() };
        let less = |gone: &[u32]| forget(&self.archive, gone, &o, NO_PROGRESS, &StopToken::new());
        let with_it = fs::read(&self.archive).unwrap();
        let new = open_with(&self.archive, "").map_or(0, |a| a.info().version);
        if base.known.len() > 1 && rng.one_in(2) {
            let gone = *rng.pick(&base.known.keys().copied().collect::<Vec<_>>());
            note(format!("without version {gone}"));
            let r = less(&[gone]);
            check(r.is_ok() || !is_honest, format!("an old version cannot go: {}", full(&r)));
            // The new one may need something that nobody can read. Then the owner of the server hears of it, and nothing has happened.
            let is_damage = r.as_ref().is_err_and(|e| e.code == Errc::Corrupt);
            check(r.is_ok() || is_damage, format!("another reason: {}", full(&r)));
            check(r.is_ok() || fs::read(&self.archive).unwrap() == with_it, "it cannot go, but something has changed");
            count(if r.is_ok() { "an old version goes" } else { "an old version cannot go" });
            // the new one may be damaged, and that is all that may be
            for (&number, files) in base.known.iter().filter(|x| *x.0 != gone) {
                let a = open_version(&self.archive, "", number, &StopToken::new());
                let is_same = a.is_ok_and(|a| crate::versions::list_of(&*a) == *files && a.check().is_ok());
                check(is_same, format!("version {number} is not what it was without {gone}"));
            }
            fs::write(&self.archive, with_it).unwrap();
        }
        note("without the new version");
        let r = less(&[new]);
        check(r.is_ok(), format!("the new version cannot go: {}", full(&r)));
        check(
            versions_in(&self.archive).is_ok_and(|now| now == base.known),
            "without it the archive is not what it was",
        );
    }

    fn reader(&self) -> Rogue {
        let pc = Pc { fingerprint: [5; 32], folder: self.pc.clone(), only_reads: true };
        Rogue::who_is(&Server::new(self.pc.parent().unwrap()), pc)
    }
    /// Requests in any order from two connections, most of which make no sense.
    fn any_requests(&self, base: &Base, rng: &mut Rng) {
        let parcel = base.honest.put_together();
        let (mut taken, only_reads) = (false, rng.one_in(3));
        let mut both: Vec<Option<Rogue>> = vec![None, None];
        for _ in 0..1 + rng.below(25) {
            let who = rng.below(2);
            // now and then it is somebody who may only read
            let rogue = both[who].get_or_insert_with(|| if only_reads { self.reader() } else { Rogue::new(&self.pc) });
            let end = [base.before.len() as u64, parcel.ledger.end][usize::from(taken)];
            let at = |rng: &mut Rng| if rng.one_in(2) { end } else { odd_number(end, rng) };
            let what = rng.below(12);
            let r = match what {
                0..=2 => {
                    let name: &[u8] = match rng.below(8) {
                        0 => b"../another/Files",
                        1 => b"none",
                        2 => &(0..rng.below(20)).map(|_| rng.number() as u8).collect::<Vec<u8>>(),
                        _ => b"Files",
                    };
                    rogue.ask([Ask::Open, Ask::Begin, Ask::Begin][what], name)
                }
                3 => rogue.ask(Ask::List, b""),
                4 | 5 => {
                    let n = if rng.one_in(2) { rng.below(5000) as u32 } else { odd_number(4096, rng) as u32 };
                    rogue.ask(Ask::Read, &[&at(rng).to_le_bytes()[..], &n.to_le_bytes()].concat())
                }
                6 | 7 => {
                    let data = vec![rng.number() as u8; rng.size(3000)];
                    rogue.ask(Ask::Add, &[&at(rng).to_le_bytes()[..], &data].concat())
                }
                8 => {
                    // all of a version, in the right order, if this one may add to it
                    let all = rogue.try_to(Ask::Begin, b"Files").and_then(|_| rogue.add(parcel.from, &parcel.data));
                    let done = all.and_then(|()| rogue.try_to(Ask::Commit, &parcel.page()));
                    check(!only_reads || done.is_err(), "somebody has added to a backup who may only read");
                    taken |= done.is_ok();
                    continue;
                }
                9 => rogue.ask(Ask::Commit, &if rng.one_in(2) { parcel.page().to_vec() } else { vec![1; PAGE] }),
                10 => rogue.say(rng.number() as u8, &vec![0; rng.size(300)]),
                _ => {
                    // the beginning of something, or anything at all
                    let mut some: Vec<u8> = (0..rng.below(30)).map(|_| rng.number() as u8).collect();
                    if rng.one_in(2) {
                        some.splice(0..0, [&[7][..], &(MOST_DATA as u32).to_le_bytes()].concat());
                    }
                    _ = rogue.send(&some);
                    both[who] = None;
                    continue;
                }
            };
            count(match &r {
                Ok((0, _)) => "a request is good",
                Ok(_) => "a request is refused",
                Err(_) => "the server hangs up",
            });
            // he has to come again
            if r.is_err() || rng.one_in(10) {
                both[who] = None;
            }
        }
        drop(both);
        self.all_is_as_it_was(base, taken);
        if rng.one_in(4) {
            self.somebody_unknown(rng);
        }
    }
    /// The same for whoever the server does not know: he gets nowhere.
    fn somebody_unknown(&self, rng: &mut Rng) {
        let server = Server::new(&self.root);
        let (mut here, mut there) = line();
        let visit = server.enter(there.hang_up()).unwrap();
        let met = std::thread::spawn(move || meet(&mut there, &visit, &[1; 32], &[2; 32], true));
        let mut some = furl_backup::Hello::OWN.pack().to_vec();
        some.extend([rng.below(10) as u8, rng.size(250) as u8, 0, 0, 0]);
        some.extend((0..rng.below(300)).map(|_| rng.number() as u8));
        if rng.one_in(4) {
            spoil_bytes(&mut some, rng);
        }
        _ = std::io::Write::write_all(&mut here, &some);
        drop(here);
        check(met.join().is_ok(), "the server falls over");
        check(server.news().is_empty() && server.pcs().is_ok_and(|x| x.is_empty()), "somebody got in");
    }

    /// Furl itself adds a version, and the connection breaks somewhere.
    fn a_line_that_breaks(&self, base: &Base, rng: &mut Rng) {
        let (here, there) = line();
        let (up, down) = (rng.size(2_000_000), rng.size(2_000_000));
        note(format!("the line breaks after {up} bytes there or {down} back"));
        let served =
            Served::on(here.breaks_after(up), serve_at(there.breaks_after(down), &self.pc), "Files", Wants::ToAdd);
        let r = served.and_then(|served| self.save_to(served));
        count(if r.is_ok() { "it was done by then" } else { "the backup breaks off" });
        check(
            r.as_ref().map_or_else(|e| (e.code, e.os_code) == (Errc::Io, 0), |_| true),
            format!("another error: {}", full(&r)),
        );
        let there = open_with(&self.archive, "").map_or(0, |a| a.info().versions.len());
        check(r.is_err() || there > base.known.len(), "nothing has come of it");
        self.all_is_as_it_was(base, there > base.known.len());
        let next = Served::new(&self.pc, "Files", Wants::ToAdd).and_then(|served| self.save_to(served));
        check(next.is_ok(), format!("the next one cannot go on: {}", full(&next)));
        let pages = fs::read(pages_of(&self.archive)).unwrap_or_default();
        check(pages.len() % (8 + PAGE) == 0 && !pages.is_empty(), "the pages of the past are not whole");
    }
    fn save_to(&self, there: impl MadeUp + 'static) -> Result<Stats> {
        let path = self.own.join("far.furl");
        mount(&path, Arc::new(there));
        let r = self.diary.snapshot_of(&path);
        unmount(&path);
        r
    }

    /// Somebody without a key reads a backup through the service of his PC. He can only read, whatever he asks for. And neither he nor a server that lies gets the service to fall over.
    fn a_window(&self, base: &Base, rng: &mut Rng) {
        let (lies, is_furl) = (rng.one_in(2), rng.one_in(2));
        let patience = Duration::from_millis(if lies { 500 } else { 60_000 });
        let (to_server, mut server) = line();
        if lies {
            server = server.lies(rng.number(), 1 + rng.size(200_000)).gives_up_after(patience);
        }
        let serves = serve_at(server, &self.pc);
        let far = Link::new(to_server.gives_up_after(patience)).and_then(|link| link.open("Files"));
        check(lies || far.is_ok(), format!("the service can't open it: {}", full(&far.as_ref().map(|_| ()))));
        if let Ok(far) = far {
            let (window, service) = line();
            let (window, passes) = (window.gives_up_after(2 * patience), pass_at(service, far));
            if is_furl {
                let (r, path) = (Served::on(window, passes, "", Wants::ToRead), self.own.join("far.furl"));
                let r = r.and_then(|served| {
                    mount(&path, Arc::new(served));
                    let r = open_with(&path, "").and_then(|a| a.check()).map(|_| ());
                    unmount(&path);
                    r
                });
                count(if r.is_ok() { "a window reads it" } else { "a window cannot read it" });
                check(lies || r.is_ok(), format!("nobody lies, and it can't be read: {}", full(&r)));
                let is_mistake = |e: &Error| e.is_internal() && e.detail != NOT_READ_BACK;
                check(!r.as_ref().is_err_and(is_mistake), format!("a mistake: {}", full(&r)));
            } else if !lies {
                self.any_requests_to_the_service(Rogue::on(window, passes), base, rng);
            } else {
                let mut rogue = Rogue::on(window, passes);
                let what = [&0u64.to_le_bytes()[..], &(MOST_DATA as u32).to_le_bytes()].concat();
                (0..3).for_each(|_| _ = rogue.ask(Ask::Read, &what));
            }
        }
        check(serves.join().is_ok(), "the server falls over");
        self.all_is_as_it_was(base, false);
    }
    fn any_requests_to_the_service(&self, mut rogue: Rogue, base: &Base, rng: &mut Rng) {
        for _ in 0..1 + rng.below(25) {
            let end = base.before.len() as u64;
            let (place, n) = (odd_number(end, rng), odd_number(4096, rng) as u32);
            let (kind, body) = match rng.below(8) {
                0 => (Ask::Open as u8, (0..rng.below(20)).map(|_| rng.number() as u8).collect()),
                1 => (rng.number() as u8, vec![rng.number() as u8; rng.size(5000)]),
                2 => (Ask::Read as u8, vec![1; rng.below(20)]),
                _ => (Ask::Read as u8, [&place.to_le_bytes()[..], &n.to_le_bytes()].concat()),
            };
            let is_known = [Ask::Open as u8, Ask::Read as u8].contains(&kind);
            match rogue.say(kind, &body) {
                Ok((0, said)) if kind == Ask::Open as u8 => {
                    check(said == end.to_le_bytes(), "it isn't as large as the service says");
                }
                Ok((0, said)) => {
                    check(kind == Ask::Read as u8 && body.len() == 12, "the service does something else than to read");
                    let place = u64::from_le_bytes(body[..8].try_into().unwrap_or_default());
                    let there = base.before.get(place.min(end) as usize..).unwrap_or_default();
                    let n = u32::from_le_bytes(body[8..].try_into().unwrap_or_default()) as usize;
                    check(said == there[..n.min(there.len())], "other bytes than those on the server");
                    count("the service reads");
                }
                Ok(_) => {
                    check(is_known, "the service answers what nobody can ask for");
                    count("the service refuses");
                }
                Err(_) => return count("the service hangs up"),
            }
        }
    }

    /// Everything that the PC hears may be wrong. It may believe it, but it does not fall over, and it does not wait for ever.
    fn a_server_that_lies(&self, rng: &mut Rng) {
        let (here, there) = line();
        let there = there.lies(rng.number(), 1 + rng.size(200_000)).gives_up_after(Duration::from_millis(500));
        let adds = rng.one_in(2);
        let wants = if adds { Wants::ToAdd } else { Wants::ToRead };
        let served =
            Served::on(here.gives_up_after(Duration::from_millis(500)), serve_at(there, &self.pc), "Files", wants);
        let r = served.and_then(|served| {
            if adds {
                return self.save_to(served).map(|_| ());
            }
            let path = self.own.join("far.furl");
            mount(&path, Arc::new(served));
            let r = open_with(&path, "").and_then(|a| a.check()).map(|_| ());
            unmount(&path);
            r
        });
        count(match (&r, adds) {
            (Ok(_), true) => "it saves all the same",
            (Ok(_), false) => "it reads all the same",
            (Err(_), true) => "it saves nothing",
            (Err(_), false) => "it cannot read that",
        });
        check(
            !r.as_ref().is_err_and(|e| e.is_internal() && e.detail != NOT_READ_BACK),
            format!("a mistake: {}", full(&r)),
        );
        check(!self.own.exists(), "something was written on the PC");
    }
}

/// What stands on the sheets.
fn spoil_version(f: &mut Forged, rng: &mut Rng) {
    let (versions, groups) = (f.versions.len(), f.groups.len());
    let k = below(rng, versions);
    match rng.below(12) {
        0 if versions != 0 => {
            note(format!("version {k} is gone"));
            f.versions.remove(k);
            // whatever comes behind it may tell its list as the difference to another one now
            if rng.one_in(2) {
                f.versions.iter_mut().skip(k).take(1).for_each(|v| v.back = 0);
            }
        }
        1 if versions != 0 => {
            note(format!("version {k} comes twice"));
            let same = f.versions[k].clone();
            f.versions.insert(k, same);
        }
        2 if versions > 1 => {
            let other = rng.below(versions);
            note(format!("versions {k} and {other} have changed places"));
            f.versions.swap(k, other);
        }
        3 | 4 if versions != 0 => {
            let v = &mut f.versions[k];
            match rng.below(9) {
                0 => v.back = odd_number(v.back.into(), rng) as u32,
                1 => v.about.number = odd_number(v.about.number.into(), rng) as u32,
                2 => v.about.files = odd_number(v.about.files.into(), rng) as u32,
                3 => v.about.created = odd_number(v.about.created, rng),
                4 => v.about.comment = "x".repeat(rng.size(3000)),
                5 => v.proven ^= true,
                6 => v.items.at = odd_number(v.items.at, rng),
                7 => v.items.plain = odd_number(v.items.plain, rng),
                _ => v.about.bytes = odd_number(v.about.bytes, rng),
            }
            note(format!("version {k} is {v:?}"));
        }
        5 if groups != 0 => {
            let g = &mut f.groups[rng.below(groups)];
            let all = [&mut g.at, &mut g.size, &mut g.start, &mut g.held, &mut g.raw_size, &mut g.opened];
            let which = rng.below(6);
            let x = all.into_iter().nth(which).unwrap();
            *x = odd_number(*x, rng);
            note(format!("number {which} of a group is {x}"));
        }
        6 if groups != 0 => {
            // it lies in what was sent
            let i = rng.below(groups);
            let (at, size) = (f.from + f.payload.len() as u64, f.groups[i].size);
            note(format!("group {i} lies somewhere else"));
            f.payload.extend((0..size).map(|_| rng.number() as u8));
            if rng.one_in(2) {
                f.groups[i].at = at
            } else {
                f.groups[i].cuts = vec![(1 + rng.number() % size.max(1), at)]
            }
        }
        7 if groups != 0 => {
            let i = rng.below(groups);
            let blocks = f.groups[i].blocks.len();
            note(format!("a block of group {i}"));
            if let Some(b) = f.groups[i].blocks.get_mut(below(rng, blocks)) {
                b.check ^= 1 << rng.below(32);
            }
        }
        8 if groups != 0 => {
            let i = rng.below(groups);
            note(format!("group {i} is gone"));
            f.groups.remove(i);
        }
        9 => {
            note("the list of files");
            spoil_bytes(f.list.get_or_insert_default(), rng);
        }
        10 => {
            note("fingerprints");
            spoil_bytes(&mut f.prints[rng.below(2)], rng);
        }
        _ => {
            let i = rng.below(2);
            f.ends[i] = odd_number(f.ends[i], rng);
            note(format!("the ends are {:?}", f.ends));
        }
    }
}
/// What stands on the page, or on a sheet that then has another checksum.
fn spoil_parcel(p: &mut Parcel, rng: &mut Rng) {
    let from = p.from;
    let ledger = &mut p.ledger;
    if rng.one_in(3) {
        let all = [
            &mut ledger.count,
            &mut ledger.stream,
            &mut ledger.held,
            &mut ledger.next_version,
            &mut ledger.next_serial,
            &mut ledger.end,
        ];
        let which = rng.below(6);
        let x = all.into_iter().nth(which).unwrap();
        *x = odd_number(*x, rng);
        return note(format!("number {which} of the page is {x}"));
    }
    let Ledger { versions, groups, prints, scattered, .. } = ledger;
    let which = rng.below(4);
    let sheet: &mut Sheet = &mut [versions, groups, prints, scattered].into_iter().nth(which).unwrap()[0];
    // unless its place has been spoiled already
    let there = sheet.at.checked_sub(from).and_then(|at| p.data.get_mut(at as usize..));
    if let Some(there) = there.and_then(|there| there.get_mut(..sheet.size as usize))
        && rng.one_in(2)
    {
        note(format!("sheet {which}"));
        let mut bytes = there.to_vec();
        spoil_bytes(&mut bytes, rng);
        bytes.resize(there.len(), 0);
        sheet.check = hash_leaf(&bytes, 0);
        there.copy_from_slice(&bytes);
        return;
    }
    let number = rng.below(5);
    let all = [&mut sheet.at, &mut sheet.size, &mut sheet.check, &mut sheet.serial, &mut sheet.plain];
    let x = all.into_iter().nth(number).unwrap();
    *x = odd_number(*x, rng);
    note(format!("number {number} of sheet {which} is {x}"));
}
