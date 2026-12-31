//! Which versions stay if people don't want to keep all of them.
use std::collections::BTreeMap;

use crate::Version;
use crate::base::system::local_date;

/// So many of the newest versions, and the newest one of each of so many days, weeks, months and years. A version stays if any of these wants it.
///
/// Only days that have a version count, and so on: a PC that was off for a month loses nothing by that.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Keep {
    pub last: u32,
    pub days: u32,
    pub weeks: u32,
    pub months: u32,
    pub years: u32,
}
impl Keep {
    /// "5", "7d4w12m" or "3,7d,2y". None if it means nothing, or if nothing would stay.
    pub fn parse(text: &str) -> Option<Self> {
        let mut keep = Self::default();
        let mut rest = text.trim();
        while !rest.is_empty() {
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            let n: u32 = rest[..digits].parse().ok().filter(|n| *n != 0)?;
            rest = &rest[digits..];
            let is_first = keep == Self::default();
            let unit = rest.bytes().next().map_or(b' ', |c| c.to_ascii_lowercase());
            let to = match unit {
                b'd' => &mut keep.days,
                b'w' => &mut keep.weeks,
                b'm' => &mut keep.months,
                b'y' => &mut keep.years,
                // "7d4" has most likely lost a letter
                b',' | b' ' if is_first => &mut keep.last,
                _ => return None,
            };
            if core::mem::replace(to, n) != 0 {
                return None; // said twice
            }
            if unit.is_ascii_alphabetic() {
                rest = &rest[1..];
            }
            let next = rest.trim_start_matches([',', ' ']);
            if next.is_empty() && !rest.is_empty() {
                return None; // something is missing behind a comma
            }
            rest = next;
        }
        (keep != Self::default()).then_some(keep)
    }
    /// The numbers of all that go, by the clock and the calendar of this PC. `versions`: in the order in which they were made.
    pub fn gone(&self, versions: &[Version]) -> Vec<u32> {
        let dates: Vec<Option<[u16; 5]>> = versions.iter().map(|v| local_date(v.created)).collect();
        let stays = self.stays(&dates);
        versions.iter().zip(stays).filter(|(_, stays)| !stays).map(|(v, _)| v.number).collect()
    }
    /// Year, month, day and what follows, from the oldest version to the newest one. None if nobody knows.
    fn stays(&self, dates: &[Option<[u16; 5]>]) -> Vec<bool> {
        let newest = dates.len().saturating_sub(self.last.max(1) as usize);
        // whoever cannot tell how old something is does not delete it for its age
        let by_age = Self { last: 0, ..*self } != Self::default();
        let mut stays: Vec<bool> =
            dates.iter().enumerate().map(|(i, date)| i >= newest || by_age && date.is_none()).collect();
        type Name = fn(i64, i64, i64) -> i64;
        let periods: [(u32, Name); 4] = [
            (self.days, |year, month, day| days_until(year, month, day)),
            // from Monday on; 1 January 1970 was a Thursday
            (self.weeks, |year, month, day| (days_until(year, month, day) + 3).div_euclid(7)),
            (self.months, |year, month, _| year * 12 + month),
            (self.years, |year, _, _| year),
        ];
        for (count, name) in periods {
            // later ones take the place of earlier ones of the same day
            let mut all: BTreeMap<i64, usize> = BTreeMap::new();
            for (i, date) in dates.iter().enumerate() {
                if let Some([year, month, day, ..]) = date.map(|x| x.map(i64::from)) {
                    all.insert(name(year, month, day), i);
                }
            }
            all.values().rev().take(count as usize).for_each(|&i| stays[i] = true);
        }
        stays
    }
}
/// Days from 1 January 1970 to this one.
pub fn days_until(year: i64, month: i64, day: i64) -> i64 {
    // years begin in March here, so that the day that only some have is the last one
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    365 * year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400) + (153 * month + 2) / 5 + day
        - 719_469
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_people_write() {
        let all = |last, days, weeks, months, years| Some(Keep { last, days, weeks, months, years });
        for (text, means) in [
            ("5", all(5, 0, 0, 0, 0)),
            (" 5 ", all(5, 0, 0, 0, 0)),
            ("7d", all(0, 7, 0, 0, 0)),
            ("7d4w12m", all(0, 7, 4, 12, 0)),
            ("7D4W12M", all(0, 7, 4, 12, 0)),
            ("12m,4w, 7d", all(0, 7, 4, 12, 0)),
            ("3,7d,2y", all(3, 7, 0, 0, 2)),
            ("3 7d", all(3, 7, 0, 0, 0)),
            ("4294967295", all(u32::MAX, 0, 0, 0, 0)),
        ] {
            assert_eq!(Keep::parse(text), means, "{text}");
        }
        for text in [
            "",
            " ",
            "0",
            "0d",
            "7d0w",
            "-1",
            "1.5",
            "x",
            "d",
            "7x",
            "7d4",
            "7d7d",
            "7d,",
            ",7d",
            "7days",
            "7 d",
            "4294967296",
            "7d 5",
        ] {
            assert_eq!(Keep::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn days_and_weeks() {
        assert_eq!(days_until(1970, 1, 1), 0);
        assert_eq!(days_until(2000, 3, 1) - days_until(2000, 2, 28), 2);
        assert_eq!(days_until(2100, 3, 1) - days_until(2100, 2, 28), 1);
        assert_eq!(days_until(2026, 12, 31), 20_818);
        // every day has the number behind that of the day before
        let mut last = days_until(1999, 12, 31);
        for year in 2000..2030 {
            for month in 1..=12 {
                let is_long = year % 4 == 0;
                let length = [31, 28 + i64::from(is_long), 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][month as usize - 1];
                for day in 1..=length {
                    assert_eq!(days_until(year, month, day), last + 1, "{day}.{month}.{year}");
                    last += 1;
                }
            }
        }
    }

    /// The day so many days after 1 January 2026, at some hour.
    fn day(n: i64, hour: u16) -> Option<[u16; 5]> {
        let n = n + days_until(2026, 1, 1);
        let year = (2020..2040).rev().find(|&y| days_until(y, 1, 1) <= n).unwrap();
        let month = (1..=12).rev().find(|&m| days_until(year, m, 1) <= n).unwrap();
        Some([year as u16, month as u16, (n - days_until(year, month, 1) + 1) as u16, hour, 0])
    }
    fn left(keep: &str, dates: &[Option<[u16; 5]>]) -> Vec<usize> {
        let stays = Keep::parse(keep).unwrap().stays(dates);
        assert_eq!(stays.len(), dates.len());
        (0..dates.len()).filter(|&i| stays[i]).collect()
    }

    #[test]
    fn which_ones_stay() {
        // one a day from Thursday, 1 January 2026, to Friday, 9 April 2027
        let daily: Vec<_> = (0..464).map(|n| day(n, 20)).collect();
        assert_eq!(left("3", &daily), [461, 462, 463]);
        assert_eq!(left("3d", &daily), [461, 462, 463]);
        // the last Sundays, and today
        assert_eq!(left("3w", &daily), [451, 458, 463]);
        // the last days of January to March, and today
        assert_eq!(left("4m", &daily), [395, 423, 454, 463]);
        assert_eq!(left("2y", &daily), [364, 463]);
        assert_eq!(left("7d4w12m", &daily).len(), 7 + 2 + 11);
        // the same again after each of them is the same as once in the end, as long as nothing is missing
        let mut there: Vec<usize> = Vec::new();
        for now in 0..daily.len() {
            there.push(now);
            let dates: Vec<_> = there.iter().map(|&i| daily[i]).collect();
            there = left("7d4w12m", &dates).into_iter().map(|i| there[i]).collect();
        }
        assert_eq!(there, left("7d4w12m", &daily));

        // the newest of each day, however many there are: nobody gets rid of old ones by making many new ones
        let mut many: Vec<_> = (0..5).map(|n| day(n, 9)).collect();
        many.extend((0..1000).map(|_| day(5, 10)));
        assert_eq!(left("3d", &many), [3, 4, 1004]);
        // a month without any
        let pause = [day(0, 9), day(1, 9), day(2, 9), day(40, 9)];
        assert_eq!(left("3d", &pause), [1, 2, 3]);
        // a clock that was wrong once: the order in which they were made counts within a day, and the newest one always stays
        let wrong = [day(10, 9), day(11, 9), day(400, 9), day(12, 9), day(11, 8)];
        assert_eq!(left("2d", &wrong), [2, 3, 4]);
        // nobody knows when that was, so it stays, unless only the number counts
        let unknown = [None, day(1, 9), day(2, 9), day(3, 9)];
        assert_eq!(left("1d", &unknown), [0, 3]);
        assert_eq!(left("1", &unknown), [3]);
        assert_eq!(left("1y", &[None]), [0]);
        assert!(left("5d", &[]).is_empty());
    }
}
