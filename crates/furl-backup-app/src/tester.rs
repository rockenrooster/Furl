//! Which of the backups in folders and on drives is tested next, and what has come of that. It does nothing itself, like `keeper`: the service asks it every few seconds, and does what it says.
//!
//! Every backup is unpacked and compared once when it's new. After that it's read once a month and compared with its checksums, which finds whatever has changed on the drive since. That can be interrupted and goes on where it was, which the first one can't: it begins
//! anew. So on a PC that is never on for long enough, the backup is only read after a few tries, and nobody says that every file was tested. As soon as the PC has been on for long enough once, that is tried again.
use std::collections::BTreeMap;

use furl_engine::KnownGroups;
use serde_json::{Value, json};

use crate::keeper::{AFTER_START, Now};
use crate::model::Flaw;
use crate::said;
use crate::when::{DAY, HOUR, MINUTE};

/// Like the server with the backups of other PCs.
pub const TEST_AGAIN: u64 = 30 * DAY;
/// After a backup somebody may want to take the drive with him, and Windows doesn't let go of one that is being read.
const AFTER_BACKUP: u64 = 10 * MINUTE;
/// The drive isn't there, or something else was in the way.
const AFTER_TROUBLE: u64 = HOUR;
/// So often it's tried to test every file, and then the backup is only read.
const TRIES: u32 = 3;
/// If the service wasn't asked for so long, the PC was asleep.
const ASLEEP: u64 = 5 * MINUTE;
/// A stretch in which nothing was in the way is still new.
const NEW: u64 = HOUR;
/// Nothing takes longer, whatever a file says.
const LONGEST: u64 = 60 * DAY;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    /// Every file of every version is unpacked and compared.
    EveryFile,
    /// The archive is read and compared with its checksums.
    Reading,
}
/// What is known of one backup.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Tested {
    /// Where that was, as `Target::place` has it.
    place: String,
    /// When every file was good, or the damage was found.
    pub every_file: Option<u64>,
    /// When all of it had been read.
    pub read: Option<u64>,
    pub flaw: Option<Flaw>,
    /// People have heard of it.
    is_told: bool,
    /// So often somebody has begun to test every file, and it never came to an end.
    tries: u32,
    /// As long as that would take.
    needs: u64,
    /// The PC has been on for long enough at a stretch since the last try.
    had_room: bool,
    /// What has been read in the round that isn't over.
    known: KnownGroups,
}
impl Tested {
    /// When it was tested the last time, in whatever way. What lies in the future was written by a clock that was wrong.
    fn last(&self, now: u64) -> Option<u64> {
        [self.every_file, self.read].into_iter().flatten().filter(|x| *x <= now.saturating_add(DAY)).max()
    }
    fn is_owed(&self) -> bool {
        self.every_file.is_none() && self.tries >= TRIES
    }
}
#[derive(Clone, PartialEq, Debug)]
pub enum Outcome {
    Done(Option<Flaw>),
    /// That wasn't possible just now, and says nothing about the backup.
    Later,
    Stopped,
    Crashed,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Next {
    Nothing,
    Begin(u32, How),
    /// Something else comes first.
    Stop,
}
#[derive(Clone, Copy, Debug)]
struct Run {
    id: u32,
    how: How,
    began: u64,
    /// That backup is off the list, or goes to another place now. So nobody wants to know any more.
    is_gone: bool,
}
#[derive(Default, Debug)]
pub struct Tester {
    all: BTreeMap<u32, Tested>,
    running: Option<Run>,
    /// Since when nothing has been in the way.
    free_since: Option<u64>,
    asked: u64,
    not_before: BTreeMap<u32, u64>,
}
impl Tester {
    /// Keeps up with the backups that are there: their numbers and places. One that goes to another place is another one.
    pub fn follow(&mut self, there: &[(u32, String)]) {
        let is_there = |id: &u32, x: &mut Tested| there.iter().any(|(i, place)| i == id && *place == x.place);
        self.all.retain(is_there);
        self.running.iter_mut().for_each(|x| x.is_gone |= !self.all.contains_key(&x.id));
        for (id, place) in there {
            self.all.entry(*id).or_insert_with(|| Tested { place: place.clone(), ..Tested::default() });
        }
        // one that is new has been backed up just now
        self.not_before.retain(|id, _| self.all.contains_key(id));
    }
    /// `is_free`: no backup is going on, and none is about to begin.
    pub fn next(&mut self, now: Now, is_free: bool) -> Next {
        let time = now.time;
        let was_away = time.abs_diff(std::mem::replace(&mut self.asked, time)) > ASLEEP;
        let is_running = self.running.is_some();
        if !is_free || now.on_battery || now.on_for < AFTER_START {
            self.free_since = None;
            return if is_running { Next::Stop } else { Next::Nothing };
        }
        if was_away {
            self.free_since = None;
        }
        let free = time.saturating_sub(*self.free_since.get_or_insert(time));
        for x in self.all.values_mut().filter(|x| x.is_owed()) {
            x.had_room |= free >= (x.needs + x.needs / 4).max(HOUR);
        }
        if let Some(x) = self.running {
            return if x.is_gone { Next::Stop } else { Next::Nothing };
        }
        let due = self.all.iter().filter_map(|(id, x)| Some((x.last(time), *id, self.due(*id, x, time, free)?)));
        let Some((_, id, how)) = due.min_by_key(|x| (x.0, x.1)) else { return Next::Nothing };
        self.running = Some(Run { id, how, began: time, is_gone: false });
        if let (How::EveryFile, Some(x)) = (how, self.all.get_mut(&id)) {
            (x.tries, x.had_room) = (x.tries.saturating_add(1), false);
        }
        Next::Begin(id, how)
    }
    fn due(&self, id: u32, x: &Tested, time: u64, free: u64) -> Option<How> {
        // the clock may have been wrong by years
        let is_over = |until: u64| until <= time || until > time.saturating_add(DAY);
        if !self.not_before.get(&id).is_none_or(|until| is_over(*until)) {
            return None;
        }
        if x.every_file.is_none() && x.tries < TRIES {
            return Some(How::EveryFile);
        }
        // It was long enough, so it may be again: from the beginning, or if the PC is never off.
        if x.is_owed() && x.had_room && (free < NEW || free / 3 >= x.needs.max(HOUR)) {
            return Some(How::EveryFile);
        }
        let is_due = x.last(time).is_none_or(|last| time.saturating_sub(last) >= TEST_AGAIN);
        is_due.then_some(How::Reading)
    }
    fn one_running(&mut self) -> Option<(How, &mut Tested)> {
        let run = self.running.filter(|x| !x.is_gone)?;
        Some((run.how, self.all.get_mut(&run.id)?))
    }
    /// How far the one is that is going on: of all of it, and after so many seconds.
    pub fn note_progress(&mut self, done: u64, total: u64, seconds: u32) {
        if let Some(x) = self.one_running().filter(|x| x.0 == How::EveryFile).map(|x| x.1) {
            let took = u64::from(seconds) * (MINUTE / 60);
            // the first moments say nothing
            let all = if done > total / 100 { took as f64 * total as f64 / done as f64 } else { 2.0 * took as f64 };
            x.needs = (all as u64).clamp(took, LONGEST);
        }
    }
    /// A part was read.
    pub fn note_read(&mut self, number: u64, is_good: bool) {
        if let Some((_, x)) = self.one_running() {
            x.known.insert(number, is_good);
        }
    }
    pub fn known(&self, id: u32) -> KnownGroups {
        self.all.get(&id).map(|x| x.known.clone()).unwrap_or_default()
    }
    pub fn end(&mut self, outcome: Outcome, time: u64) {
        let Some(Run { id, how, began, is_gone: false }) = self.running.take() else { return };
        let Some(x) = self.all.get_mut(&id) else { return };
        match outcome {
            Outcome::Done(flaw) => {
                match how {
                    How::EveryFile => (x.every_file, x.tries, x.needs) = (Some(time), 0, 0),
                    How::Reading => x.read = Some(time),
                }
                x.known.clear();
                // whoever has heard of it doesn't hear it again every month
                x.is_told &= flaw.is_some();
                x.flaw = flaw;
            }
            Outcome::Later => {
                // nobody has really tried it
                if how == How::EveryFile && time.saturating_sub(began) < AFTER_START {
                    x.tries = x.tries.saturating_sub(1);
                }
                self.not_before.insert(id, time.saturating_add(AFTER_TROUBLE));
            }
            Outcome::Crashed => _ = self.not_before.insert(id, time.saturating_add(DAY)),
            Outcome::Stopped => {}
        }
    }
    /// A backup has come across damage. Every file is tested as soon as there is time for that, and until then nobody may take this backup for good.
    pub fn came_across(&mut self, id: u32, why: String) {
        // what is known already says more, and people have heard of it
        if let Some(x) = self.all.get_mut(&id).filter(|x| x.flaw.is_none()) {
            let (place, flaw) = (std::mem::take(&mut x.place), Some(Flaw { why, ..Flaw::default() }));
            *x = Tested { place, flaw, ..Tested::default() };
        }
    }
    /// There is a new version. So the drive is there, whatever was before.
    pub fn backed_up(&mut self, id: u32, time: u64) {
        self.not_before.insert(id, time.saturating_add(AFTER_BACKUP));
    }
    pub fn of(&self, id: u32) -> Option<&Tested> {
        self.all.get(&id)
    }
    pub fn running(&self) -> Option<(u32, How)> {
        self.running.filter(|x| !x.is_gone).map(|x| (x.id, x.how))
    }
    /// Damage that people have not heard of.
    pub fn news(&mut self, is_anybody_there: bool) -> Vec<u32> {
        let new = self.all.iter_mut().filter(|(_, x)| is_anybody_there && x.flaw.is_some() && !x.is_told);
        new.map(|(id, x)| (x.is_told = true, *id).1).collect()
    }

    /// Everything that has to be there after the next start of the PC.
    pub fn write(&self) -> String {
        let one = |(id, x): (&u32, &Tested)| {
            let known: Vec<_> = x.known.iter().collect();
            json!({
                "id": id, "place": x.place, "everyFile": x.every_file, "read": x.read, "flaw": x.flaw.as_ref().map(said::flaw_to_json), "told": x.is_told, "tries": x.tries, "needs": x.needs, "hadRoom": x.had_room, "known": known,
            })
        };
        format!("{}\n", json!({ "tests": self.all.iter().map(one).collect::<Vec<_>>() }))
    }
    /// If anything in there makes no sense, everything is tested anew, and that is all.
    pub fn read(text: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(text).ok()?;
        let maybe = |v: &Value| if v.is_null() { Some(None) } else { v.as_u64().map(Some) };
        let mut all = BTreeMap::new();
        for x in v["tests"].as_array()? {
            let known = |x: &Value| Some((x.get(0)?.as_u64()?, x.get(1)?.as_bool()?));
            let one = Tested {
                place: x["place"].as_str()?.into(),
                every_file: maybe(x.get("everyFile")?)?,
                read: maybe(x.get("read")?)?,
                flaw: if x.get("flaw")?.is_null() { None } else { Some(said::flaw(&x["flaw"])?) },
                is_told: x["told"].as_bool()?,
                tries: x["tries"].as_u64()?.try_into().ok()?,
                needs: x["needs"].as_u64()?.min(LONGEST),
                had_room: x["hadRoom"].as_bool()?,
                known: x["known"].as_array()?.iter().map(known).collect::<Option<_>>()?,
            };
            if all.insert(u32::try_from(x["id"].as_u64()?).ok()?, one).is_some() {
                return None;
            }
        }
        Some(Self { all, ..Self::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1000 * DAY;
    fn two() -> Tester {
        let mut t = Tester::default();
        t.follow(&[(1, "a".into()), (2, "b".into())]);
        t
    }
    fn at(time: u64) -> Now {
        Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true }
    }
    /// The service asks all the time. Returns what came of it, and when.
    fn ask(t: &mut Tester, from: u64, until: u64) -> Option<(Next, u64)> {
        (from..=until).step_by(MINUTE as usize).find_map(|time| match t.next(at(time), true) {
            Next::Nothing => None,
            next => Some((next, time)),
        })
    }
    fn some() -> Flaw {
        Flaw { why: String::new(), files: vec![("a".into(), "b".into())], count: 1 }
    }

    /// Each once as a whole, and from then on once a month.
    #[test]
    fn once_new_and_then_every_month() {
        let mut t = two();
        for id in [1, 2] {
            assert_eq!(t.next(at(0), true), Next::Begin(id, How::EveryFile));
            assert_eq!(t.next(at(MINUTE), true), Next::Nothing, "one at a time");
            t.end(Outcome::Done(None), START + HOUR);
            assert!(t.of(id).unwrap().every_file == Some(START + HOUR) && t.of(id).unwrap().read.is_none());
        }
        assert_eq!(t.next(at(HOUR + TEST_AGAIN - 1), true), Next::Nothing);
        assert_eq!(t.next(at(HOUR + TEST_AGAIN), true), Next::Begin(1, How::Reading));
        t.end(Outcome::Done(None), START + 31 * DAY);
        let x = t.of(1).unwrap();
        assert_eq!((x.every_file, x.read), (Some(START + HOUR), Some(START + 31 * DAY)));
        // the other one has waited longer by now
        assert_eq!(t.next(at(31 * DAY), true), Next::Begin(2, How::Reading));
    }
    /// A backup has come across damage: people hear of it once, every file is tested soon, and what that finds is what counts.
    #[test]
    fn damage_that_a_backup_has_found() {
        for found in [None, Some(some())] {
            let mut t = Tester::default();
            t.follow(&[(1, "a".into())]);
            assert_eq!(t.next(at(0), true), Next::Begin(1, How::EveryFile));
            t.end(Outcome::Done(None), START + HOUR);
            t.backed_up(1, START + DAY);
            t.came_across(1, "why".into());
            t.came_across(1, "once more".into());
            assert_eq!(t.of(1).unwrap().flaw.as_ref().map(|x| &x.why[..]), Some("why"));
            assert!(t.of(1).unwrap().every_file.is_none(), "nobody takes it for good");
            assert_eq!((t.news(true), t.news(true)), (vec![1], vec![]));
            assert_eq!(ask(&mut t, DAY, 2 * DAY), Some((Next::Begin(1, How::EveryFile), DAY + AFTER_BACKUP)));
            t.end(Outcome::Done(found.clone()), START + DAY + HOUR);
            assert!(t.of(1).unwrap().flaw == found && t.news(true).is_empty());
        }
    }
    /// A backup comes first, and so does whoever has pulled the plug or just started the PC.
    #[test]
    fn never_in_the_way() {
        for (now, is_free) in [
            (at(HOUR), false),
            (Now { on_battery: true, ..at(HOUR) }, true),
            (Now { on_for: AFTER_START - 1, ..at(HOUR) }, true),
        ] {
            let mut t = two();
            assert_eq!(t.next(now, is_free), Next::Nothing);
            assert_eq!(t.next(at(HOUR), true), Next::Begin(1, How::EveryFile));
            assert_eq!(t.next(now, is_free), Next::Stop);
        }
        // the drive may go along with somebody right after the backup, and if it isn't there nobody looks all the time
        let mut t = Tester::default();
        t.backed_up(1, START);
        t.follow(&[(1, "a".into())]);
        assert_eq!(ask(&mut t, 0, HOUR), Some((Next::Begin(1, How::EveryFile), AFTER_BACKUP)));
        t.end(Outcome::Later, START + 11 * MINUTE);
        assert_eq!(ask(&mut t, 11 * MINUTE, DAY).unwrap().1, 11 * MINUTE + AFTER_TROUBLE);
        assert_eq!(t.of(1).unwrap().tries, 1, "the one before doesn't count");
        // whoever makes another backup has the drive there
        t.end(Outcome::Later, START + 2 * HOUR);
        t.backed_up(1, START + 2 * HOUR);
        assert_eq!(ask(&mut t, 2 * HOUR, DAY).unwrap().1, 2 * HOUR + AFTER_BACKUP);
        // it goes to another place, or nobody wants it any more
        t.follow(&[(1, "c".into())]);
        assert!(t.running().is_none() && t.next(at(3 * HOUR), true) == Next::Stop);
        t.end(Outcome::Done(None), START + 3 * HOUR);
        assert_eq!(*t.of(1).unwrap(), Tested { place: "c".into(), ..Tested::default() }, "that was about another one");
        assert_eq!(t.next(at(3 * HOUR), true), Next::Begin(1, How::EveryFile));
        t.follow(&[]);
        assert_eq!(t.next(at(3 * HOUR), true), Next::Stop);
        t.end(Outcome::Stopped, START + 3 * HOUR);
        assert_eq!(t.next(at(3 * HOUR), true), Next::Nothing);
    }
    /// A PC that is on for two hours a day, and it would take five to test every file.
    #[test]
    fn a_pc_that_is_never_on_for_long() {
        let mut t = two();
        t.follow(&[(1, "a".into())]);
        for day in 0..3 {
            let (next, when) = ask(&mut t, day * DAY, day * DAY + 2 * HOUR).unwrap();
            assert_eq!((next, when), (Next::Begin(1, How::EveryFile), day * DAY));
            t.note_progress(40, 100, 7200);
            t.end(Outcome::Stopped, START + day * DAY + 2 * HOUR);
        }
        // now it is only read, over several days
        for (day, number) in [(3, 7), (4, 8)] {
            assert_eq!(ask(&mut t, day * DAY, day * DAY + 2 * HOUR), Some((Next::Begin(1, How::Reading), day * DAY)));
            assert_eq!(t.known(1).len() as u64, day - 3);
            t.note_read(number, true);
            t = Tester::read(&t.write()).unwrap(); // the PC is off
        }
        assert_eq!(ask(&mut t, 5 * DAY, 5 * DAY), Some((Next::Begin(1, How::Reading), 5 * DAY)));
        t.end(Outcome::Done(None), START + 5 * DAY + HOUR);
        let x = t.of(1).unwrap();
        assert!(
            x.every_file.is_none() && x.read.is_some() && t.known(1).is_empty(),
            "nobody says that every file is good"
        );

        // two hours are still not enough, and a PC that was asleep wasn't on
        for day in 6..12 {
            assert_eq!(ask(&mut t, day * DAY, day * DAY + 2 * HOUR), None, "day {day}");
        }
        // Then it is on for eight hours once. That it was long enough is known in the evening, so it begins the next morning.
        assert_eq!(ask(&mut t, 12 * DAY, 12 * DAY + 8 * HOUR), None);
        t = Tester::read(&t.write()).unwrap();
        assert_eq!(ask(&mut t, 13 * DAY, 13 * DAY), Some((Next::Begin(1, How::EveryFile), 13 * DAY)));
        t.end(Outcome::Stopped, START + 13 * DAY + HOUR);
        // it didn't work, so it waits until there was room once more
        assert_eq!(ask(&mut t, 14 * DAY, 14 * DAY + 2 * HOUR), None);
        // and a PC that is always on doesn't have to be turned off for it
        let (next, when) = ask(&mut t, 15 * DAY, 17 * DAY).unwrap();
        assert!(next == Next::Begin(1, How::EveryFile) && when <= 15 * DAY + 16 * HOUR, "{}", when / HOUR);
        t.end(Outcome::Done(None), START + 17 * DAY);
        assert!(t.of(1).unwrap().every_file.is_some());
        assert_eq!(ask(&mut t, 17 * DAY, 17 * DAY + TEST_AGAIN).unwrap().0, Next::Begin(1, How::Reading));
    }
    #[test]
    fn people_hear_it_once() {
        let mut t = two();
        let round = |t: &mut Tester, time: u64, flaw: Option<Flaw>| {
            t.running = Some(Run { id: 1, how: How::Reading, began: START, is_gone: false });
            t.end(Outcome::Done(flaw), START + time);
        };
        round(&mut t, 0, Some(some()));
        assert!(t.news(false).is_empty(), "nobody is there");
        assert_eq!((t.news(true), t.news(true)), (vec![1], vec![]));
        t = Tester::read(&t.write()).unwrap();
        round(&mut t, DAY, Some(Flaw { count: 2, ..some() }));
        assert!(t.news(true).is_empty() && t.of(1).unwrap().flaw.as_ref().unwrap().count == 2);
        // it was good in between
        round(&mut t, 2 * DAY, None);
        round(&mut t, 3 * DAY, Some(some()));
        assert_eq!(t.news(true), [1]);
    }
    /// The clock was wrong, and is right again, or the other way round.
    #[test]
    fn clocks_that_jump() {
        let mut t = two();
        t.follow(&[(1, "a".into())]);
        t.running = Some(Run { id: 1, how: How::EveryFile, began: START, is_gone: false });
        t.end(Outcome::Done(None), START + 3000 * DAY);
        assert_eq!(t.next(at(0), true), Next::Begin(1, How::Reading));
        t.end(Outcome::Later, START + 3000 * DAY);
        assert_eq!(t.next(at(0), true), Next::Begin(1, How::Reading), "or nothing would be tested for years");
        t.end(Outcome::Done(None), 0);
        assert_eq!(t.next(Now { time: 0, ..at(0) }, true), Next::Nothing);
    }
    #[test]
    fn a_file_that_makes_no_sense() {
        let mut t = two();
        t.all.get_mut(&1).unwrap().flaw = Some(some());
        t.all.get_mut(&1).unwrap().known = (0..100).map(|i| (u64::MAX - i, i % 3 == 0)).collect();
        t.all.get_mut(&2).unwrap().needs = u64::MAX;
        let text = t.write();
        let back = Tester::read(&text).unwrap();
        assert!(back.all[&1] == t.all[&1] && back.all[&2].needs == LONGEST);
        // cut off anywhere, or with something else in place of any value
        for at in 0..text.trim_end().len() {
            assert!(Tester::read(&text[..at]).is_none(), "{at}");
        }
        for (a, b) in [
            ("\"place\":\"a\"", "\"place\":7"),
            ("true", "1"),
            ("\"id\":2", "\"id\":1"),
            ("\"tries\":0", "\"tries\":-1"),
            ("\"known\":[]", "\"known\":{}"),
        ] {
            assert!(text.contains(a) && Tester::read(&text.replacen(a, b, 1)).is_none(), "{b}");
        }
    }
}
