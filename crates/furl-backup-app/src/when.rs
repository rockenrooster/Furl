//! When a backup is due, when to try again, and when to tell people that something is wrong.
//!
//! Nothing in here looks at a clock or a disk: whoever asks says what time it is. Times are those of the engine, 100 ns each since 1601, and do not know of summer time. What day it is, and how late, a
//! `Calendar` knows.
use furl_engine::archive::keep::days_until;

pub const MINUTE: u64 = 60 * 10_000_000;
pub const HOUR: u64 = 60 * MINUTE;
pub const DAY: u64 = 24 * HOUR;
/// After a backup that failed, for as many times as there are numbers. Then it is the turn of the next one.
const TRY_AGAIN: [u64; 2] = [10 * MINUTE, HOUR];
/// So long may a backup be missing before somebody hears of it, and so long may one take.
pub const MISSING: u64 = 3 * DAY;

/// Year, month, day, hour and minute on the wall, or None if nobody knows. In the service that is `furl_engine::local_date`.
pub type Calendar<'a> = &'a dyn Fn(u64) -> Option<[u16; 5]>;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Often {
    /// So many hours after the last one began.
    Hours(u32),
    /// At this hour and minute, on these days of the week, from Monday on.
    At { hour: u16, minute: u16, on: [bool; 7] },
}
impl Often {
    /// Whether another one is due since the one that began at `last`.
    fn is_due_since(&self, last: u64, now: u64, calendar: Calendar) -> bool {
        // The clock was wrong then. Without this nothing would be backed up until that time has come.
        if last > now.saturating_add(DAY) {
            return true;
        }
        let passed = now.saturating_sub(last);
        match self {
            Self::Hours(n) => passed >= u64::from(*n).max(1).saturating_mul(HOUR),
            Self::At { .. } => match (calendar(last), calendar(now)) {
                (Some(last), Some(now)) => self.turn(now) > self.turn(last),
                _ => passed >= DAY,
            },
        }
    }
    /// The day of the newest backup that should have begun by then. If the clock goes back an hour that is the same one twice, and if an hour is missing it begins right after that.
    fn turn(&self, [year, month, day, hour, minute]: [u16; 5]) -> Option<i64> {
        let Self::At { hour: at_hour, minute: at_minute, on } = self else { return None };
        let today = days_until(year.into(), month.into(), day.into());
        let newest = if (hour, minute) >= (*at_hour, *at_minute) { today } else { today - 1 };
        // 1 January 1970 was a Thursday
        (0..7).map(|back| newest - back).find(|day| on[(day + 3).rem_euclid(7) as usize])
    }
}

/// What has become of the backups of a profile so far.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Past {
    /// When somebody made this profile.
    pub made: u64,
    /// When the newest backup began for the first time, whatever has become of it.
    pub began: Option<u64>,
    /// How many times that one has failed since then.
    pub tries: u32,
    /// How many have failed since the last one that went well, whichever they were, and when the last of them did.
    pub failed: u32,
    pub failed_at: u64,
    /// When the newest one began that is complete.
    pub good: Option<u64>,
    /// What was written down about it is gone. So there may have been a good one, and nobody begins anew without a word.
    pub is_forgotten: bool,
    /// Where the newest good one is, as `Target::place` has it, if the profile has another place by now.
    pub elsewhere: Option<String>,
    /// Somebody who may decide about it has started the newest one by hand, and it isn't there yet. That also goes for further tries.
    pub is_manual: bool,
}
impl Past {
    pub fn is_due(&self, often: &Often, now: u64, calendar: Calendar) -> bool {
        let Some(began) = self.began else { return true };
        often.is_due_since(began, now, calendar) || self.is_time_to_try_again(now)
    }
    /// When it is due for the first time from now on. None if that is too far away for anybody to see.
    pub fn next(&self, often: &Often, now: u64, calendar: Calendar) -> Option<u64> {
        let is_due = |time| self.is_due(often, time, calendar);
        if is_due(now) {
            return Some(now);
        }
        // as soon as it is due it stays so
        let (mut before, mut step) = (now, MINUTE);
        let mut after = loop {
            let time = now.checked_add(step).filter(|_| step < 10_000 * DAY)?;
            if is_due(time) {
                break time;
            }
            (before, step) = (time, 2 * step);
        };
        while after - before > 1 {
            let middle = before + (after - before) / 2;
            if is_due(middle) { after = middle } else { before = middle }
        }
        Some(after)
    }
    fn is_time_to_try_again(&self, now: u64) -> bool {
        let wait = self.tries.checked_sub(1).and_then(|i| TRY_AGAIN.get(i as usize));
        wait.is_some_and(|wait| now >= self.failed_at.saturating_add(*wait) || self.failed_at > now.saturating_add(DAY))
    }
    /// A backup begins. `asked`: because somebody wants one now. That is always a new one, and never another try of one that failed.
    pub fn begin(&mut self, often: &Often, asked: bool, now: u64, calendar: Calendar) {
        let is_another_try =
            !asked && self.tries != 0 && self.began.is_some_and(|began| !often.is_due_since(began, now, calendar));
        if !is_another_try {
            self.is_manual &= asked;
            (self.began, self.tries) = (Some(now), 0);
        }
    }
    pub fn succeed(&mut self) {
        (self.good, self.tries, self.failed, self.is_forgotten) = (self.began, 0, 0, false);
        self.elsewhere = None;
        self.is_manual = false;
    }
    /// Whether there is a good one at this place. Or may be, if nobody knows.
    pub fn had_one_at(&self, place: &str) -> bool {
        (self.good.is_some() || self.is_forgotten) && self.elsewhere.as_ref().is_none_or(|x| x == place)
    }
    /// The next one goes to another place than the last one, and there is nothing there yet. So it is due like the first one, as soon as the one that `is_running` is over.
    pub fn move_from(&mut self, place: String, is_running: bool) {
        if self.good.is_some() || self.is_forgotten {
            self.elsewhere.get_or_insert(place);
        }
        if !is_running {
            (self.began, self.tries, self.failed) = (None, 0, 0);
        }
    }
    /// It broke off, or could not even begin. So does one that was still going on when the PC went off.
    pub fn fail(&mut self, now: u64) {
        (self.tries, self.failed) = (self.tries.saturating_add(1), self.failed.saturating_add(1));
        self.failed_at = now;
    }
    /// Somebody has stopped it. That is no failure, and nobody tries again before the next one is due.
    pub fn call_off(&mut self) {
        (self.tries, self.is_manual) = (0, false);
    }
    /// What people should hear. The same as long as nothing changes, so whoever tells them remembers what he has said. `is_running`: this one is going on right now. `can_begin`: if one is due it begins by itself,
    /// and not only when the PC is plugged in again.
    pub fn trouble(
        &self, often: &Often, is_running: bool, can_begin: bool, now: u64, calendar: Calendar,
    ) -> Option<Trouble> {
        let has_failed = self.failed as usize > TRY_AGAIN.len();
        // It may go well this time. But if several in a row have failed people hear of it, also if there is always one that is due or going on.
        if !has_failed && (is_running || can_begin && self.is_due(often, now, calendar)) {
            return None;
        }
        let (last, then) = (self.good.unwrap_or(self.made), now.saturating_sub(MISSING));
        // One that was due three days ago has not come yet. So whoever only wants one a week hears nothing in between.
        if last <= then && often.is_due_since(last, then, calendar) {
            Some(Trouble::Missing { since: self.good })
        } else {
            has_failed.then_some(Trouble::Failed)
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Trouble {
    /// Several in a row have failed.
    Failed,
    /// There has been none for days. `since`: the last good one, if there ever was one.
    Missing { since: Option<u64> },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From 1 January 1601 to 1 January 1970.
    const UNTIL_1970: i64 = 134_774;
    /// This time by a clock that never changes.
    fn at(year: i64, month: i64, day: i64, hour: u64, minute: u64) -> u64 {
        (days_until(year, month, day) + UNTIL_1970) as u64 * DAY + hour * HOUR + minute * MINUTE
    }
    fn plain(time: u64) -> Option<[u16; 5]> {
        let day = (time / DAY) as i64 - UNTIL_1970;
        let year = (1970..).find(|y| days_until(y + 1, 1, 1) > day)?;
        let month = (1..=12).rev().find(|&m| days_until(year, m, 1) <= day)?;
        let rest = time % DAY;
        let all =
            [year, month, day - days_until(year, month, 1) + 1, (rest / HOUR) as i64, (rest % HOUR / MINUTE) as i64];
        Some(all.map(|x| x as u16))
    }
    /// Central Europe: an hour ahead, and two from 28 March 2027, 1:00, to 31 October 2027, 1:00.
    fn europe(time: u64) -> Option<[u16; 5]> {
        let is_summer = (at(2027, 3, 28, 1, 0)..at(2027, 10, 31, 1, 0)).contains(&time);
        plain(time + if is_summer { 2 * HOUR } else { HOUR })
    }
    #[test]
    fn when_the_next_one_begins() {
        let start = at(2027, 3, 25, 12, 0); // a Thursday
        let only = |day: usize| Often::At { hour: 21, minute: 30, on: core::array::from_fn(|i| i == day) };
        let past = Past { began: Some(start), good: Some(start), ..Default::default() };
        for (often, calendar, expected) in [
            (Often::Hours(6), plain as fn(u64) -> _, at(2027, 3, 25, 18, 0)),
            (daily(21, 30), plain, at(2027, 3, 25, 21, 30)),
            (daily(11, 0), plain, at(2027, 3, 26, 11, 0)),
            (only(2), plain, at(2027, 3, 31, 21, 30)),
            // on the wall it is later than in London, and on Sunday one hour more
            (daily(21, 30), europe, at(2027, 3, 25, 20, 30)),
            (only(6), europe, at(2027, 3, 28, 19, 30)),
        ] {
            let next = past.next(&often, start, &calendar).unwrap();
            assert_eq!(next, expected, "{often:?}: {:?}", calendar(next));
            assert_eq!(past.next(&often, start + 7 * MINUTE + 1, &calendar), Some(expected), "whenever somebody asks");
        }
        // one that has failed is tried again long before, and one that was never made is due at once
        let failed = Past { tries: 1, failed: 1, failed_at: start, ..past.clone() };
        assert_eq!(failed.next(&daily(21, 30), start, &plain), Some(start + 10 * MINUTE));
        assert_eq!(Past::default().next(&daily(21, 30), start, &plain), Some(start));
        let never = Often::Hours(u32::MAX);
        assert!(past.next(&never, start, &plain).is_none() && !past.is_due(&never, start + 1000 * DAY, &plain));
    }
    const EVERY_DAY: [bool; 7] = [true; 7];
    fn daily(hour: u16, minute: u16) -> Often {
        Often::At { hour, minute, on: EVERY_DAY }
    }
    /// Asks every minute from one time to another, lets every backup go well at once, and says when they began.
    fn run(often: &Often, past: &mut Past, from: u64, to: u64, calendar: Calendar) -> Vec<u64> {
        let mut all = Vec::new();
        for now in (from..to).step_by(MINUTE as usize) {
            if past.is_due(often, now, calendar) {
                past.begin(often, false, now, calendar);
                past.succeed();
                all.push(now);
            }
        }
        all
    }
    fn after(began: u64) -> Past {
        Past { made: began, began: Some(began), good: Some(began), ..Default::default() }
    }

    #[test]
    fn every_day_at_the_same_time() {
        let mut past = Past { made: at(2027, 1, 4, 15, 0), ..Default::default() };
        let all = run(&daily(21, 30), &mut past, at(2027, 1, 4, 15, 0), at(2027, 1, 7, 0, 0), &plain);
        // the first one at once
        let want = [(4, 15, 0), (4, 21, 30), (5, 21, 30), (6, 21, 30)].map(|(d, h, m)| at(2027, 1, d, h, m));
        assert_eq!(all, want);
        // just after midnight, and at the end of a year
        let mut past = after(at(2027, 12, 30, 0, 0));
        let all = run(&daily(0, 0), &mut past, at(2027, 12, 30, 0, 1), at(2028, 1, 2, 0, 0), &plain);
        assert_eq!(all, [at(2027, 12, 31, 0, 0), at(2028, 1, 1, 0, 0)]);
    }
    #[test]
    fn some_days_of_the_week() {
        // Monday and Friday; 4 January 2027 was a Monday
        let often = Often::At { hour: 8, minute: 0, on: [true, false, false, false, true, false, false] };
        let mut past = after(at(2027, 1, 4, 8, 0));
        let all = run(&often, &mut past, at(2027, 1, 4, 8, 1), at(2027, 1, 16, 0, 0), &plain);
        assert_eq!(all, [8, 11, 15].map(|day| at(2027, 1, day, 8, 0)));
        // on none of them: never by itself, but for the first one
        let never = Often::At { hour: 8, minute: 0, on: [false; 7] };
        assert!(run(&never, &mut past, at(2027, 1, 16, 0, 0), at(2027, 1, 30, 0, 0), &plain).is_empty());
    }
    #[test]
    fn every_few_hours() {
        let mut past = after(at(2027, 1, 4, 8, 0));
        let all = run(&Often::Hours(6), &mut past, at(2027, 1, 4, 8, 1), at(2027, 1, 5, 9, 0), &plain);
        assert_eq!(all, [(4, 14), (4, 20), (5, 2), (5, 8)].map(|(day, hour)| at(2027, 1, day, hour, 0)));
        // nobody can want one all the time
        assert!(!after(at(2027, 1, 4, 8, 0)).is_due(&Often::Hours(0), at(2027, 1, 4, 8, 59), &plain));
    }
    /// In spring there is no 2:30, and in autumn there are two. One backup for each day all the same.
    #[test]
    fn summer_time() {
        let often = daily(2, 30);
        let mut past = after(at(2027, 3, 26, 12, 0));
        let all = run(&often, &mut past, at(2027, 3, 26, 12, 1), at(2027, 3, 29, 12, 0), &europe);
        assert_eq!(all, [at(2027, 3, 27, 1, 30), at(2027, 3, 28, 1, 0), at(2027, 3, 29, 0, 30)]);
        assert_eq!(
            all.iter().map(|x| europe(*x).unwrap()[3..].to_vec()).collect::<Vec<_>>(),
            [[2, 30], [3, 0], [2, 30]]
        );
        let mut past = after(at(2027, 10, 29, 12, 0));
        let all = run(&often, &mut past, at(2027, 10, 29, 12, 1), at(2027, 11, 1, 12, 0), &europe);
        assert_eq!(all, [at(2027, 10, 30, 0, 30), at(2027, 10, 31, 0, 30), at(2027, 11, 1, 1, 30)]);
    }
    /// One, and not one for each day that has passed.
    #[test]
    fn the_pc_was_off_for_a_month() {
        for often in [daily(21, 0), Often::Hours(4)] {
            let mut past = after(at(2027, 1, 4, 21, 0));
            let on_again = at(2027, 2, 6, 9, 13);
            assert_eq!(past.trouble(&often, false, true, on_again, &plain), None, "the next one comes at once");
            assert_eq!(run(&often, &mut past, on_again, on_again + 2 * HOUR, &plain), [on_again]);
        }
    }
    #[test]
    fn a_clock_that_was_wrong() {
        for often in [daily(21, 0), Often::Hours(24)] {
            let now = at(2027, 1, 4, 22, 0);
            // it was years ahead, or years behind
            for then in [at(2031, 5, 1, 0, 0), at(2015, 1, 1, 0, 0), 0] {
                assert!(after(then).is_due(&often, now, &plain), "{then}");
            }
            // or somebody has put it right by some minutes
            assert!(!after(now + 5 * MINUTE).is_due(&often, now, &plain));
        }
        // one that failed in the future is not waited for either
        let past = Past { tries: 1, failed: 1, failed_at: at(2031, 1, 1, 0, 0), ..after(at(2027, 1, 4, 21, 0)) };
        assert!(past.is_due(&daily(21, 0), at(2027, 1, 4, 22, 0), &plain));
        // nobody knows what day it is
        let past = after(at(2027, 1, 4, 21, 0));
        let due = |hours| past.is_due(&daily(21, 0), at(2027, 1, 4, 21, 0) + hours * HOUR, &|_| None);
        assert_eq!((due(23), due(24)), (false, true));
    }
    /// Ten minutes and an hour later. Then somebody hears of it, and the next one has as many tries.
    #[test]
    fn one_that_fails() {
        let (often, start) = (daily(21, 0), at(2027, 1, 4, 21, 0));
        let mut past = after(start - DAY);
        let mut tries = Vec::new();
        for now in (start..start + DAY + 2 * HOUR).step_by(MINUTE as usize) {
            if past.is_due(&often, now, &plain) {
                assert_eq!(
                    past.trouble(&often, false, true, now, &plain),
                    (past.failed >= 3).then_some(Trouble::Failed)
                );
                past.begin(&often, false, now, &plain);
                past.fail(now);
                tries.push((now - start) / MINUTE);
            }
            // from the third one on, also while the next day begins with its own tries
            let want = (past.failed >= 3).then_some(Trouble::Failed);
            assert_eq!(past.trouble(&often, false, true, now, &plain), want, "{}", (now - start) / MINUTE);
        }
        assert_eq!(tries, [0, 10, 70, 1440, 1450, 1510]);
        assert_eq!((past.good, past.began), (Some(start - DAY), Some(start + DAY)));
        // the third one goes well
        past.tries = 2;
        past.begin(&often, false, start + DAY + 3 * HOUR, &plain);
        past.succeed();
        assert_eq!((past.good, past.failed), (Some(start + DAY), 0));
        assert_eq!(past.trouble(&often, false, true, start + DAY + 3 * HOUR, &plain), None);
    }
    /// "Back up now" in the middle of the day is a backup of its own, and the next one comes when it always does.
    #[test]
    fn one_in_between() {
        let (often, noon) = (daily(21, 0), at(2027, 1, 4, 12, 0));
        let mut past = after(noon - 15 * HOUR);
        assert!(!past.is_due(&often, noon, &plain));
        past.begin(&often, true, noon, &plain);
        past.succeed();
        assert_eq!((past.began, past.good), (Some(noon), Some(noon)));
        assert_eq!(run(&often, &mut past, noon, noon + DAY, &plain), [noon + 9 * HOUR]);
    }
    /// The next one is due before the last one has had all its tries. People hear of it after the third failure in a row all the same.
    #[test]
    fn one_that_fails_every_hour() {
        let start = at(2027, 1, 4, 21, 0);
        for (often, lasts, want) in [(Often::Hours(1), 0, 60), (Often::Hours(1), 55, 175), (Often::Hours(2), 0, 70)] {
            let (mut past, mut ends, mut heard) = (after(start - 2 * HOUR), None, None);
            for minute in 0..300 {
                let now = start + minute * MINUTE;
                if ends.is_none() && past.is_due(&often, now, &plain) {
                    past.begin(&often, false, now, &plain);
                    ends = Some(minute + lasts);
                }
                if ends.is_some_and(|x| x <= minute) {
                    past.fail(now);
                    ends = None;
                }
                if ends.is_none() && past.trouble(&often, false, true, now, &plain).is_some() {
                    heard = heard.or(Some(minute));
                }
            }
            assert_eq!(heard, Some(want), "{often:?}, {lasts} minutes each");
            past.begin(&often, false, start + DAY, &plain);
            past.succeed();
            assert_eq!((past.failed, past.trouble(&often, false, true, start + DAY, &plain)), (0, None));
        }
    }
    /// Whoever wants one now gets a new one, whether the last one still has tries left or none.
    #[test]
    fn one_in_between_after_failures() {
        let (often, midnight) = (Often::Hours(24), at(2027, 1, 4, 0, 0));
        for failures in 1..=4 {
            let mut past = after(midnight - DAY);
            past.begin(&often, false, midnight, &plain);
            (0..failures).for_each(|i| past.fail(midnight + i * HOUR));
            let noon = midnight + 12 * HOUR;
            past.begin(&often, true, noon, &plain);
            assert_eq!((past.began, past.tries), (Some(noon), 0));
            past.succeed();
            assert_eq!(past.good, Some(noon));
            assert_eq!([noon + DAY - MINUTE, noon + DAY].map(|now| past.is_due(&often, now, &plain)), [false, true]);
        }
    }
    /// Three days after the first one that has not come. Whoever wants one a week has not missed one after three days.
    #[test]
    fn none_for_days() {
        let monday = at(2027, 1, 4, 21, 0);
        let weekly = Often::At { hour: 21, minute: 0, on: [true, false, false, false, false, false, false] };
        for (often, days) in [(daily(21, 0), 4), (weekly, 10), (Often::Hours(24), 4)] {
            // each one begins and fails, so there is always one that is not due
            let hears = |good: Option<u64>, hours: u64| {
                let now = monday + hours * HOUR;
                let past = Past {
                    made: monday,
                    good,
                    began: Some(now),
                    tries: 1,
                    failed: 1,
                    failed_at: now,
                    ..Past::default()
                };
                past.trouble(&often, false, true, now, &plain)
            };
            for good in [Some(monday), None] {
                assert_eq!(hears(good, days * 24 - 1), None, "{often:?}");
                assert_eq!(hears(good, days * 24), Some(Trouble::Missing { since: good }), "{often:?}");
            }
        }
    }
}
