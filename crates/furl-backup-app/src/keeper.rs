//! Which backup begins now, what has become of all of them, and what people have to hear. It does nothing itself: the service asks it every minute, and does what it says.
use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::profile::Profile;
use crate::when::{Calendar, HOUR, MINUTE, MISSING, Past, Trouble};

/// After the PC has started, people want to work, and drives and networks may still be missing.
const AFTER_START: u64 = 5 * MINUTE;

/// Whoever gets files back out of a backup on a server isn't disturbed by the next one. But after so long he is, or somebody could keep all backups away by reading for ever.
pub const READERS_GET: u64 = 2 * HOUR;

/// What the service sees of the PC.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Now {
    pub time: u64,
    /// How long the PC has been on.
    pub on_for: u64,
    pub on_battery: bool,
    /// Somebody would see a message.
    pub is_anybody_there: bool,
}

#[derive(Default, Debug)]
pub struct Keeper {
    pasts: BTreeMap<u32, Past>,
    running: Option<u32>,
    /// Somebody has pressed "Back up now". The one who came first is first.
    asked: Vec<u32>,
    /// What people have heard already, so that nobody hears the same twice.
    told: BTreeMap<u32, Trouble>,
    /// Backups that somebody gets files out of just now.
    read: Vec<u32>,
    /// Those that wait for that, and since when.
    held: BTreeMap<u32, u64>,
    /// Somebody doesn't want to wait for that.
    at_once: Vec<u32>,
}
impl Keeper {
    /// The one to begin, if none is running. It counts as running from then on, until `end`.
    pub fn next(&mut self, profiles: &[Profile], now: Now, calendar: Calendar) -> Option<u32> {
        self.follow(profiles, now.time);
        let may_begin = now.on_for >= AFTER_START && !now.on_battery;
        let is_due = |x: &&Profile| !x.paused && may_begin && self.pasts[&x.id].is_due(&x.often, now.time, calendar);
        let mut due: Vec<u32> = profiles.iter().filter(is_due).map(|x| x.id).collect();
        // the one that has waited longest, so that one that fails again and again is in nobody's way
        due.sort_by_key(|id| self.pasts[id].began);
        // whoever asks for one does not want to wait
        let wanted: Vec<u32> = self.asked.iter().copied().chain(due).filter(|id| self.running != Some(*id)).collect();
        self.held.retain(|id, _| wanted.contains(id));
        let has_to_wait: Vec<bool> = wanted.iter().map(|id| self.has_to_wait(*id, now.time)).collect();
        if self.running.is_some() {
            return None;
        }
        let id = wanted[has_to_wait.iter().position(|x| !x)?];
        let asked = self.asked.contains(&id);
        self.take_back(id);
        self.held.remove(&id);
        let often = &profiles.iter().find(|x| x.id == id)?.often;
        self.pasts.get_mut(&id)?.begin(often, asked, now.time, calendar);
        self.running = Some(id);
        Some(id)
    }
    /// Whether somebody gets files out of it, now that it is its turn.
    fn has_to_wait(&mut self, id: u32, time: u64) -> bool {
        if !self.read.contains(&id) {
            self.held.remove(&id);
            return false;
        }
        let since = self.held.entry(id).or_insert(time);
        // somebody may have set the clock back
        *since = time.min(*since);
        time - *since < READERS_GET && !self.at_once.contains(&id)
    }
    /// Out of these somebody gets files just now.
    pub fn note_readers(&mut self, read: Vec<u32>) {
        self.read = read;
    }
    /// If it waits for somebody who gets files out of it: until when at most. After that, or if somebody doesn't want it, it can only be another backup that it waits for.
    pub fn waits_until(&self, id: u32, time: u64) -> Option<u64> {
        let until = self.held.get(&id)?.saturating_add(READERS_GET);
        (until > time && !self.at_once.contains(&id)).then_some(until)
    }
    /// The same as `ask` for somebody who doesn't want to wait for that.
    pub fn insist(&mut self, id: u32) {
        self.ask(id);
        if self.running != Some(id) && !self.at_once.contains(&id) {
            self.at_once.push(id);
        }
    }
    /// For these there was something written down, and nobody can read it. All are due, and each adds a version if its archive is there.
    pub fn forgotten(profiles: &[Profile], time: u64) -> Self {
        let mut all = Self::default();
        all.follow(profiles, time);
        all.pasts.values_mut().for_each(|x| x.is_forgotten = true);
        all
    }
    /// Keeps up with profiles that people have made and removed.
    pub fn follow(&mut self, profiles: &[Profile], time: u64) {
        let is_there = |id: &u32| profiles.iter().any(|x| x.id == *id);
        self.pasts.retain(|id, _| is_there(id));
        self.told.retain(|id, _| is_there(id));
        self.asked.retain(is_there);
        self.at_once.retain(is_there);
        for x in profiles {
            self.pasts.entry(x.id).or_insert_with(|| Past { made: time, ..Default::default() });
        }
    }
    /// The one that was running is done, or broke off. `is_good`: there is a new version.
    pub fn end(&mut self, is_good: bool, time: u64) {
        // somebody may have removed its profile meanwhile
        if let Some(id) = self.running.take()
            && let Some(past) = self.pasts.get_mut(&id)
        {
            if is_good {
                past.succeed();
                // whatever goes wrong from now on is news again, also if nobody has asked in between
                self.told.remove(&id);
            } else {
                past.fail(time);
            }
        }
    }
    /// Its profile has another place now than this one. If it is going on this has to be said again when it has ended.
    pub fn move_from(&mut self, id: u32, place: String) {
        if let Some(past) = self.pasts.get_mut(&id) {
            past.move_from(place, self.running == Some(id));
            self.told.remove(&id);
        }
    }
    /// "Back up now", also for one that is paused.
    pub fn ask(&mut self, id: u32) {
        if self.running != Some(id) && !self.asked.contains(&id) {
            self.asked.push(id);
        }
    }
    /// The same person doesn't want it any more.
    pub fn take_back(&mut self, id: u32) {
        self.asked.retain(|x| *x != id);
        self.at_once.retain(|x| *x != id);
    }
    /// Somebody has asked for it, and another one comes first.
    pub fn is_waiting(&self, id: u32) -> bool {
        self.asked.contains(&id)
    }
    /// What people have heard about it, as long as that is still so.
    pub fn trouble(&self, id: u32) -> Option<Trouble> {
        self.told.get(&id).copied()
    }
    /// Since the one that is going on has begun for the first time.
    pub fn runs_for(&self, time: u64) -> Option<u64> {
        Some(time.saturating_sub(self.pasts.get(&self.running?)?.began?))
    }
    pub fn running(&self) -> Option<u32> {
        self.running
    }
    pub fn past(&self, id: u32) -> Option<&Past> {
        self.pasts.get(&id)
    }
    /// What people have not heard yet. Each trouble once, until all was well in between. As long as nobody is there it waits: backups mostly run while people sleep.
    pub fn news(&mut self, profiles: &[Profile], now: Now, calendar: Calendar) -> Vec<(u32, Trouble)> {
        let mut news = Vec::new();
        if !now.is_anybody_there {
            return news;
        }
        // perhaps it hangs, and as long as it does nothing else begins
        let lasts_too_long = self.runs_for(now.time).is_some_and(|x| x >= MISSING);
        for x in profiles.iter().filter(|x| !x.paused) {
            let Some(past) = self.pasts.get(&x.id) else { continue };
            let is_running = self.running == Some(x.id) && !lasts_too_long;
            let can_begin = !now.on_battery && !lasts_too_long;
            match past.trouble(&x.often, is_running, can_begin, now.time, calendar) {
                // It is about to be tried again. That is no news, neither good nor bad.
                None if past.failed != 0 || past.is_due(&x.often, now.time, calendar) => {}
                None => _ = self.told.remove(&x.id),
                Some(trouble) if self.told.insert(x.id, trouble) != Some(trouble) => news.push((x.id, trouble)),
                _ => {}
            }
        }
        news
    }

    /// Everything that has to be there after the next start of the PC.
    pub fn write(&self) -> String {
        let past = |(id, x): (&u32, &Past)| {
            let told = self.told.get(id).map(|x| match x {
                Trouble::Failed => json!("failed"),
                Trouble::Missing { since } => json!({ "since": since }),
            });
            json!({
                "id": id, "made": x.made, "began": x.began, "tries": x.tries, "failed": x.failed, "failedAt": x.failed_at, "good": x.good, "forgotten": x.is_forgotten, "elsewhere": x.elsewhere, "told": told,
                "running": self.running == Some(*id),
            })
        };
        format!("{:#}\n", json!({ "backups": self.pasts.iter().map(past).collect::<Vec<_>>() }))
    }
    /// None if it can't be read. One that was running when the PC went off has failed.
    pub fn read(file: &str, time: u64) -> Option<Self> {
        let v: Value = serde_json::from_str(file).ok()?;
        let mut all = Self::default();
        let mut broken_off = None;
        for x in v["backups"].as_array()? {
            let number = |name: &str| x[name].as_u64();
            // null is an answer, and nothing at all is none
            let maybe = |v: &Value| if v.is_null() { Some(None) } else { v.as_u64().map(Some) };
            let id = number("id")?.try_into().ok()?;
            let past = Past {
                made: number("made")?,
                began: maybe(x.get("began")?)?,
                tries: number("tries")?.try_into().ok()?,
                failed: number("failed")?.try_into().ok()?,
                failed_at: number("failedAt")?,
                good: maybe(x.get("good")?)?,
                is_forgotten: x["forgotten"].as_bool()?,
                elsewhere: match x.get("elsewhere")? {
                    Value::Null => None,
                    place => Some(place.as_str()?.into()),
                },
            };
            match x.get("told")? {
                Value::Null => {}
                v if v.as_str() == Some("failed") => _ = all.told.insert(id, Trouble::Failed),
                v => _ = all.told.insert(id, Trouble::Missing { since: maybe(v.get("since")?)? }),
            }
            if x["running"].as_bool()? {
                broken_off = Some(id);
            }
            if all.pasts.insert(id, past).is_some() {
                return None;
            }
        }
        all.running = broken_off;
        all.end(false, time);
        Some(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::{Target, What};
    use crate::when::{DAY, HOUR, Often};

    /// Two that run every day, and nobody knows what day it is. So one is due a day after it began.
    fn two() -> Vec<Profile> {
        let one = |id| Profile::new(id, id.into(), "x", What::Files(vec![]), Target::Folder("".into()));
        [1, 2].map(|id| Profile { often: Often::Hours(24), ..one(id) }).to_vec()
    }
    const START: u64 = 1000 * DAY;
    fn at(time: u64) -> Now {
        Now { time: START + time, on_for: DAY, on_battery: false, is_anybody_there: true }
    }
    fn nobody_knows(_: u64) -> Option<[u16; 5]> {
        None
    }
    impl Keeper {
        fn at(&mut self, profiles: &[Profile], time: u64) -> Option<u32> {
            self.next(profiles, at(time), &nobody_knows)
        }
        fn hears(&mut self, profiles: &[Profile], time: u64) -> Vec<(u32, Trouble)> {
            self.news(profiles, at(time), &nobody_knows)
        }
    }

    #[test]
    fn one_at_a_time() {
        let (all, mut k) = (two(), Keeper::default());
        assert_eq!((k.at(&all, 0), k.at(&all, HOUR), k.running()), (Some(1), None, Some(1)));
        k.end(true, START + HOUR);
        assert_eq!((k.at(&all, HOUR), k.at(&all, HOUR)), (Some(2), None));
        k.end(true, START + HOUR);
        assert_eq!((k.at(&all, 2 * HOUR), k.past(1).unwrap().good), (None, Some(START)));
        assert_eq!((k.at(&all, DAY + 2 * HOUR), k.at(&all, DAY + 2 * HOUR)), (Some(1), None));
        // whoever has waited longest comes first, although the other one stands before him
        k.end(false, START + DAY + 3 * HOUR);
        assert_eq!(k.at(&all, DAY + 4 * HOUR), Some(2));
    }
    /// Somebody gets files out of the first one. The other one goes on, and the first one begins as soon as he is done, or after two hours.
    #[test]
    fn whoever_gets_files_back_goes_first() {
        let (all, mut k) = (two(), Keeper::default());
        k.note_readers(vec![1]);
        assert_eq!(k.at(&all, 0), Some(2));
        k.end(true, START);
        assert_eq!(
            (k.at(&all, HOUR), k.waits_until(1, START), k.waits_until(2, START)),
            (None, Some(START + READERS_GET), None)
        );
        k.note_readers(vec![]);
        assert_eq!((k.at(&all, HOUR), k.waits_until(1, START)), (Some(1), None));
        k.end(true, START + HOUR);
        // for as long as he likes, if none is due
        k.note_readers(vec![1, 2]);
        assert_eq!((k.at(&all, 23 * HOUR), k.waits_until(1, START)), (None, None));
        // counted from when it was due, and not from when he began
        assert_eq!((k.at(&all, 25 * HOUR), k.at(&all, 25 * HOUR + READERS_GET - 1)), (None, None));
        assert!(k.at(&all, 25 * HOUR + READERS_GET).is_some());
        k.end(true, START + 27 * HOUR);

        // "Back up now" waits as well, unless somebody doesn't want that
        let mut k = Keeper::default();
        let paused: Vec<Profile> = all.iter().map(|x| Profile { paused: true, ..x.clone() }).collect();
        k.note_readers(vec![1]);
        k.ask(1);
        // or nobody would know who it is about
        k.follow(&paused, START);
        assert_eq!((k.at(&paused, 0), k.is_waiting(1), k.waits_until(1, START).is_some()), (None, true, true));
        k.ask(2);
        assert_eq!(k.at(&paused, 0), Some(2), "nobody else has to wait for that");
        k.end(true, START);
        // another one is going on, and that is all that it waits for then
        k.ask(2);
        assert_eq!(k.at(&paused, 0), Some(2));
        k.insist(1);
        assert_eq!((k.at(&paused, 1), k.is_waiting(1), k.waits_until(1, START)), (None, true, None));
        k.end(true, START);
        assert_eq!((k.at(&paused, 1), k.is_waiting(1)), (Some(1), false));
        k.end(true, START);
        // that was only for this one
        k.ask(1);
        assert_eq!(k.at(&paused, 2), None);
        k.take_back(1);
        assert_eq!((k.at(&paused, 3), k.waits_until(1, START)), (None, None));
    }
    #[test]
    fn when_nothing_begins_by_itself() {
        let (mut all, mut k) = (two(), Keeper::default());
        for not_now in [Now { on_for: 4 * MINUTE, ..at(0) }, Now { on_battery: true, ..at(0) }] {
            assert_eq!(k.next(&all, not_now, &nobody_knows), None);
            // but somebody can want it all the same
            k.ask(2);
            k.ask(2);
            assert_eq!((k.next(&all, not_now, &nobody_knows), k.running()), (Some(2), Some(2)));
            k.ask(2);
            k.end(true, START);
            assert_eq!(k.next(&all, not_now, &nobody_knows), None, "only once");
            k.ask(2);
            k.take_back(2);
            assert_eq!((k.is_waiting(2), k.next(&all, not_now, &nobody_knows)), (false, None));
        }
        all[0].paused = true;
        assert_eq!(k.at(&all, 0), None);
        assert!(k.hears(&all, 30 * DAY).iter().all(|x| x.0 != 1), "whoever has paused it knows that");
        k.ask(1);
        assert_eq!(k.at(&all, 0), Some(1));
    }
    #[test]
    fn profiles_come_and_go() {
        let (all, mut k) = (two(), Keeper::default());
        k.at(&all, 0);
        k.ask(2);
        // both are removed, one while it runs
        assert_eq!(k.at(&[], HOUR), None);
        k.end(true, START + HOUR);
        assert_eq!((k.at(&[], HOUR), k.past(1), k.past(2), k.running()), (None, None, None, None));
        // one with the same number would be a new one
        k.at(&all[..1], 2 * HOUR);
        assert_eq!(k.past(1).map(|x| (x.made, x.good)), Some((START + 2 * HOUR, None)));
    }
    /// One message when it has failed for good, one after days without a backup, and then peace until all is well again.
    #[test]
    fn what_people_hear() {
        let (all, mut k) = (two()[..1].to_vec(), Keeper::default());
        k.at(&all, 0);
        k.end(true, START);
        let mut heard = Vec::new();
        for minute in 0..20 * 24 * 60 {
            let time = minute * MINUTE;
            if k.at(&all, time).is_some() {
                // it is running, and may go well
                let news = k.hears(&all, time);
                assert!(news.is_empty() || k.past(1).unwrap().failed >= 3);
                heard.extend(news.into_iter().map(|(_, x)| (time / HOUR, x)));
                k.end(!(DAY..15 * DAY).contains(&time), START + time);
            }
            heard.extend(k.hears(&all, time).into_iter().map(|(_, x)| (time / HOUR, x)));
            // whatever happens, it is the same after a new start of the PC
            if minute % 97 == 0 {
                k = Keeper::read(&k.write(), START + time).unwrap();
            }
        }
        let since = Some(START);
        assert_eq!(heard, [(25, Trouble::Failed), (96, Trouble::Missing { since })]);
        assert!(k.told.is_empty());
    }
    /// Backups that take so long that the next one is due as soon as one has failed: there is never a quiet moment, and people hear of it all the same.
    #[test]
    fn one_after_the_other_fails() {
        for lasts in [0, 59, 60, 61, 200] {
            let (mut all, mut k) = (two()[..1].to_vec(), Keeper::default());
            all[0].often = Often::Hours(1);
            k.at(&all, 0);
            k.end(true, START);
            let (mut ends, mut heard, mut failures) = (None, Vec::new(), 0);
            for minute in 60..5 * 24 * 60 {
                let time = minute * MINUTE;
                if ends.is_some_and(|x| x <= minute) {
                    k.end(false, START + time);
                    (ends, failures) = (None, failures + 1);
                }
                if minute % 7 == 0 {
                    let (running, text) = (k.running, k.write());
                    k = Keeper::read(&text.replace("\"running\": true", "\"running\": false"), START + time).unwrap();
                    k.running = running;
                }
                // the service asks after the next one has begun
                if k.at(&all, time).is_some() {
                    ends = Some(minute + lasts);
                }
                heard.extend(k.hears(&all, time).into_iter().map(|(_, x)| (failures, x)));
            }
            assert_eq!(heard[0], (3, Trouble::Failed), "{lasts} minutes each");
            assert!(matches!(heard[1..], [(_, Trouble::Missing { .. })]), "{lasts} minutes each: {heard:?}");
        }
    }
    /// The PC was off for a month. The backup that begins now may take hours, and nobody has to hear that there was none for so long.
    #[test]
    fn the_first_one_after_a_month() {
        let (all, mut k) = (two()[..1].to_vec(), Keeper::default());
        k.at(&all, 0);
        k.end(true, START);
        assert_eq!((k.at(&all, 30 * DAY), k.hears(&all, 30 * DAY)), (Some(1), vec![]));
        assert_eq!(k.hears(&all, 30 * DAY + 5 * HOUR), []);
        // but if that one fails, and trying again does not help
        for time in [0, 10, 70].map(|x| 30 * DAY + 6 * HOUR + x * MINUTE) {
            k.at(&all, time);
            k.end(false, START + time);
        }
        assert_eq!(k.hears(&all, 31 * DAY), [(1, Trouble::Missing { since: Some(START) })]);
    }
    /// A laptop that is only plugged in while it is off. No backup begins, and nobody would know of it.
    #[test]
    fn always_on_battery() {
        let (all, mut k) = (two()[..1].to_vec(), Keeper::default());
        k.at(&all, 0);
        k.end(true, START);
        let mut heard = Vec::new();
        for hour in 0..20 * 24 {
            let now = Now { on_battery: true, ..at(hour * HOUR) };
            assert_eq!(k.next(&all, now, &nobody_knows), None);
            heard.extend(k.news(&all, now, &nobody_knows).into_iter().map(|(_, x)| (hour, x)));
        }
        assert_eq!(heard, [(96, Trouble::Missing { since: Some(START) })]);
        // plugged in, it begins, and all is well again
        assert_eq!((k.at(&all, 20 * DAY), k.hears(&all, 20 * DAY)), (Some(1), vec![]));
        k.end(true, START + 20 * DAY);
        assert!(k.hears(&all, 20 * DAY).is_empty() && k.trouble(1).is_none());
    }
    /// All that goes wrong at night people hear in the morning, also if the PC was off in between.
    #[test]
    fn nobody_is_there() {
        let (all, mut k) = (two()[..1].to_vec(), Keeper::default());
        for time in [0, 10, 70].map(|x| x * MINUTE) {
            assert_eq!(k.at(&all, time), Some(1));
            k.end(false, START + time);
            let now = Now { is_anybody_there: false, ..at(time) };
            assert_eq!(k.news(&all, now, &nobody_knows), []);
        }
        k = Keeper::read(&k.write(), START + 2 * HOUR).unwrap();
        assert_eq!(k.hears(&all, 9 * HOUR), [(1, Trouble::Failed)]);
        assert_eq!(k.hears(&all, 9 * HOUR), []);
    }
    /// Perhaps it hangs, or the network is very slow. People hear of it, and of the other one that waits for it.
    #[test]
    fn one_that_never_ends() {
        let (all, mut k) = (two(), Keeper::default());
        for id in [1, 2] {
            assert_eq!(k.at(&all, 0), Some(id));
            k.end(true, START);
        }
        let mut heard = Vec::new();
        for hour in 24..10 * 24 {
            k.at(&all, hour * HOUR);
            assert_eq!(k.running(), Some(1));
            heard.extend(k.hears(&all, hour * HOUR).into_iter().map(|(id, _)| (hour, id)));
        }
        assert_eq!(heard, [(96, 1), (96, 2)]);
        k.end(true, START + 10 * DAY);
        assert_eq!((k.at(&all, 10 * DAY), k.hears(&all, 10 * DAY), k.trouble(1)), (Some(2), vec![], None));
        k.end(true, START + 10 * DAY);
        assert!(k.hears(&all, 10 * DAY).is_empty() && k.trouble(2).is_none());
    }
    /// Somebody pauses a backup that fails, makes one by hand, and lets it go on later. When it fails again, that is news.
    #[test]
    fn a_good_one_while_it_is_paused() {
        for pauses in [false, true] {
            let (mut all, mut k) = (two()[..1].to_vec(), Keeper::default());
            let fails = |k: &mut Keeper, all: &[Profile], from: u64| {
                let mut heard = Vec::new();
                for time in [0, 10, 70].map(|x| from + x * MINUTE) {
                    assert_eq!(k.at(all, time), Some(1));
                    k.end(false, START + time);
                    heard.extend(k.hears(all, time));
                }
                heard
            };
            assert_eq!(fails(&mut k, &all, 0), [(1, Trouble::Failed)]);
            all[0].paused = pauses;
            k.ask(1);
            assert_eq!(k.at(&all, 90 * MINUTE), Some(1));
            k.end(true, START + 90 * MINUTE);
            k = Keeper::read(&k.write(), START + 91 * MINUTE).unwrap();
            all[0].paused = false;
            assert_eq!(fails(&mut k, &all, DAY + 90 * MINUTE), [(1, Trouble::Failed)], "paused: {pauses}");
        }
    }
    #[test]
    fn after_a_new_start() {
        let (all, mut k) = (two(), Keeper::default());
        k.at(&all, 0);
        k.end(true, START);
        k.at(&all, 0);
        k.told.insert(1, Trouble::Failed);
        k.told.insert(2, Trouble::Missing { since: None });
        // the PC goes off while the second one is running, so that one is tried again ten minutes later
        let mut again = Keeper::read(&k.write(), START + HOUR).unwrap();
        assert_eq!((again.running(), again.past(2).unwrap().failed, &again.told), (None, 1, &k.told));
        assert_eq!(again.past(1), k.past(1));
        assert_eq!((again.at(&all, HOUR + 9 * MINUTE), again.at(&all, HOUR + 10 * MINUTE)), (None, Some(2)));
        // whatever is missing or cut off
        let text = k.write();
        assert!((0..text.trim_end().len()).all(|n| Keeper::read(&text[..n], START).is_none()));
        let good: Value = serde_json::from_str(&text).unwrap();
        for name in
            ["id", "made", "began", "tries", "failed", "failedAt", "good", "forgotten", "elsewhere", "told", "running"]
        {
            for other in [None, Some(json!(-1)), Some(json!([]))] {
                let mut v = good.clone();
                let one = v["backups"][0].as_object_mut().unwrap();
                match &other {
                    Some(other) => _ = one.insert(name.into(), other.clone()),
                    None => _ = one.remove(name),
                }
                assert!(Keeper::read(&v.to_string(), START).is_none(), "{name}: {other:?}");
            }
        }
        let mut v = good;
        v["backups"][1]["id"] = json!(1);
        assert!(Keeper::read(&v.to_string(), START).is_none(), "two with the same number");
    }
}
