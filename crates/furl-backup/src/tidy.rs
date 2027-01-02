//! Takes old versions out of the archives on the server. Only the server does that, by a rule that nobody can change from another PC, and by its own clock: what a version says about its time comes from the
//! other PC, and whoever has taken that over could make good versions look old.
//!
//! The owner of the server can also delete any version, or a whole backup (`delete_versions`, `delete_backup`). `serve` knows nothing of that: no PC can ask for it.
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File as Plain};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use furl_engine::archive::container::{Container, Header};
use furl_engine::archive::io::File;
use furl_engine::archive::ledger::{Ledger, PAGE};
use furl_engine::base::Res;
use furl_engine::base::pool::attempt;
use furl_engine::{CreateOptions, Errc, Error, Keep, NO_PROGRESS, ProgressFn, Result, StopToken, Version, forget};

use crate::check::book_of;
use crate::kept::{self, RECORD, pages_of};
use crate::{Kept, Server, newest};

/// What has become of an archive.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct Tidied {
    /// The versions that went.
    pub gone: Vec<u32>,
    /// Nothing went, because there is something strange about this version. Perhaps somebody has encrypted or deleted all files on that PC, and then the older versions are the good ones. They stay until the owner of the
    /// server says that all is well, see `confirmed`. If there are several it is the first one: all before it are good for certain, and nobody agrees to one that he has not seen.
    pub held: Option<(u32, Strange)>,
    /// Nothing went although it was time, because a PC reads the archive.
    pub put_off: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Strange {
    /// Unusually much in it is new.
    MuchIsNew,
    /// It has less than half of the files of the one before.
    FilesAreGone,
}
/// Of all that is in a version so much can be new, and nobody wonders: a quarter. What somebody has encrypted is new as a whole, and can't be made smaller.
const USUAL: u64 = 4;
/// What these numbers say comes from the PC, so this is about programs that encrypt or delete files there. Whoever knows Furl and has taken over the PC can lie.
pub fn strange(x: &Version, before: &Version) -> Option<Strange> {
    if x.added > x.bytes / USUAL {
        Some(Strange::MuchIsNew)
    } else if x.files < before.files.div_ceil(2) {
        Some(Strange::FilesAreGone)
    } else {
        None
    }
}

impl Server {
    /// `confirmed`: the last version that the owner has looked at, or 0. `suspects`: see `unusual`. `patience`: so long does a PC that has the archive open get to finish. Nobody is disturbed if there is nothing to do.
    /// `spares_readers`: nor is a PC that only reads the archive, perhaps to restore all of its files. `now`: as FILETIME, for what came in the last 24 hours.
    #[allow(clippy::too_many_arguments)]
    pub fn tidy(
        &self, archive: &Path, keep: &Keep, confirmed: u32, suspects: &[(u32, Strange)], patience: Duration,
        spares_readers: bool, now: u64, stop: &StopToken,
    ) -> Result<Tidied> {
        let look = || attempt(|| plan(archive, keep, confirmed, suspects, now)).map_err(|e| e.into_error(archive));
        let first = look()?;
        if first.gone.is_empty() {
            return Ok(first);
        }
        let Some(_alone) = self.alone(archive, patience, spares_readers)? else {
            return Ok(Tidied { put_off: true, ..Tidied::default() });
        };
        // somebody may have added one meanwhile
        let latest = look()?;
        if !latest.gone.is_empty() {
            forget(archive, &latest.gone, &CreateOptions::default(), NO_PROGRESS, stop)?;
            // If that fails there is more than anybody needs, and the next time does it.
            let _ = thin_out(archive, &latest.gone.iter().copied().collect());
        }
        Ok(latest)
    }
    /// The owner of the server wants to have these versions gone, whichever they are. One has to stay. An error if anybody has the archive open: he goes first. `begins`: nobody is in the way any more, and nobody can come, so from here on it can take a while. With an error nothing goes.
    pub fn delete_versions(
        &self, archive: &Path, numbers: &[u32], begins: impl FnOnce() -> Result, progress: Option<ProgressFn<'_>>,
        stop: &StopToken,
    ) -> Result {
        let _alone = self.alone_now(archive)?;
        // If the power has failed while a PC was adding a version, that one comes first, or it would go as well. And whoever reads the archive without asking this server is in the way.
        attempt(|| {
            drop(Kept::begin(archive)?);
            drop(File::open_to_change(archive, true)?);
            Ok(())
        })
        .map_err(|e| e.into_error(archive))?;
        begins()?;
        forget(archive, numbers, &CreateOptions::default(), progress, stop)?;
        // as above
        let _ = thin_out(archive, &numbers.iter().copied().collect());
        Ok(())
    }
    /// The same for a whole backup. The PC may begin a new one in its place, see `kept::DELETED`.
    pub fn delete_backup(&self, archive: &Path) -> Result {
        let _alone = self.alone_now(archive)?;
        attempt(|| kept::delete(archive)).map_err(|e| e.into_error(archive))
    }
}
/// All versions of an archive, the oldest one first, with the times of this PC's clock.
pub fn versions_in(archive: &Path) -> Result<Vec<Version>> {
    let look = || {
        let file = Arc::new(kept::open(archive)?);
        let now = newest(&file, file.size()?)?.0;
        with_times(archive, &now)
    };
    attempt(look).map_err(|e| e.into_error(archive))
}
fn with_times(archive: &Path, now: &Container) -> Res<Vec<Version>> {
    let times = times_of(archive, &now.header)?;
    let mut versions: Vec<Version> = book_of(now).versions.iter().map(|x| x.about.clone()).collect();
    // one that the owner has put there himself has no other time
    versions.iter_mut().for_each(|x| x.created = times.get(&x.number).copied().unwrap_or(x.created));
    Ok(versions)
}
/// The versions after `confirmed` that the owner should look at, in order. `suspects`: those that count as unusual whatever they look like, see `suspects_without`.
pub fn unusual(versions: &[Version], confirmed: u32, suspects: &[(u32, Strange)]) -> Vec<(u32, Strange)> {
    let why = |x: &[Version]| {
        let suspect = suspects.iter().find(|s| s.0 == x[1].number).map(|s| s.1);
        Some((x[1].number, suspect.or_else(|| strange(&x[1], &x[0]))?))
    };
    versions.windows(2).filter(|x| x[1].number > confirmed).filter_map(why).collect()
}
/// What `suspects` has to be before some versions go. If somebody has encrypted all files, everything is new in one version only. Without that one, the next one would look like any other, although it has the same files, and the good
/// versions before it would be deleted by the rule. So the suspicion goes over to that one.
pub fn suspects_without(
    versions: &[Version], gone: &[u32], unusual: &[(u32, Strange)], suspects: &[(u32, Strange)],
) -> Vec<(u32, Strange)> {
    let of = |all: &[(u32, Strange)], v: &Version| all.iter().find(|x| x.0 == v.number).map(|x| x.1);
    let (mut all, mut handed_on) = (Vec::new(), None);
    for v in versions {
        if gone.contains(&v.number) {
            handed_on = handed_on.or(of(unusual, v));
        } else if let Some(why) = of(suspects, v).or(handed_on.take()) {
            all.push((v.number, why));
        }
    }
    all
}
/// What the comment of a version ends with if somebody has started it by hand who may decide about the backup.
pub const MANUAL: &str = " manual";
pub fn is_manual(v: &Version) -> bool {
    v.comment.starts_with("Furl Backup ") && v.comment.ends_with(MANUAL)
}
/// What a rule for old versions lets go of, by their numbers. With a rule that goes by days and weeks, everything from the last 24 hours stays all the same: whoever makes two backups in a row wants to find both.
/// Later, only the last one of each day is left. Those from the future stay as well, and the rule counts without them: a clock that was wrong for some days must not take the place of the days that come after. `keeps_manual`: those that somebody has started by hand stay until somebody deletes them, and the rule counts without them. `now`: as FILETIME. Of one that seems to come from the future nobody knows how old it is.
pub fn too_old(keep: &Keep, versions: &[Version], keeps_manual: bool, now: u64) -> Vec<u32> {
    const DAY: u64 = 24 * 60 * 60 * 10_000_000;
    let goes_by_date = Keep { last: 0, ..*keep } != Keep::default();
    let is_ahead = |v: &Version| goes_by_date && v.created > now.saturating_add(DAY);
    let counts = |v: &&Version| !(keeps_manual && is_manual(v) || is_ahead(v));
    let versions: Vec<Version> = versions.iter().filter(counts).cloned().collect();
    let is_recent = |n: &u32| versions.iter().any(|v| v.number == *n && v.created.saturating_add(DAY) > now);
    keep.gone(&versions).into_iter().filter(|n| !(goes_by_date && is_recent(n))).collect()
}
fn plan(archive: &Path, keep: &Keep, confirmed: u32, suspects: &[(u32, Strange)], time: u64) -> Res<Tidied> {
    let file = Arc::new(kept::open(archive)?);
    let (now, page) = newest(&file, file.size()?)?;
    if page.is_some() {
        // the power has failed in the middle of something, and the next PC that adds a version puts that right
        return Ok(Tidied::default());
    }
    let versions = with_times(archive, &now)?;
    if let Some(held) = unusual(&versions, confirmed, suspects).into_iter().next() {
        return Ok(Tidied { held: Some(held), ..Default::default() });
    }
    Ok(Tidied { gone: too_old(keep, &versions, true, time), held: None, put_off: false })
}

/// When which version came, by the clock of this PC.
fn times_of(archive: &Path, header: &Header) -> Res<BTreeMap<u32, u64>> {
    let mut all = BTreeMap::new();
    each_page(archive, |record| {
        let (time, page) = record.split_first_chunk().expect("it is longer");
        let page: &[u8; PAGE] = page.try_into().expect("that is the rest");
        // of two for the same version the first one never counted
        if let Ok(Some(ledger)) = Ledger::of_page(page, header, archive) {
            all.insert(made_by(&ledger), u64::from_le_bytes(*time));
        }
    })?;
    Ok(all)
}
/// The version that this page has added.
fn made_by(page: &Ledger) -> u32 {
    u32::try_from(page.next_version.saturating_sub(1)).unwrap_or(0)
}
fn each_page(archive: &Path, mut act: impl FnMut(&[u8])) -> Res {
    let file = match File::open(&pages_of(archive)) {
        Err(e) if e.code == Errc::NotFound => return Ok(()),
        file => file?,
    };
    let mut record = [0; RECORD as usize];
    for i in 0..file.size()? / RECORD {
        if file.read_at(i * RECORD, &mut record)? == record.len() {
            act(&record);
        }
    }
    Ok(())
}
/// Pages of versions that are gone lead nowhere any more. By the rule, the last one always stays: it tells what was written last if the power fails. If the owner has deleted the newest version, its page goes as well: the archive is newer than any page
/// then, so if its newest one can't be read, `newest` knows that the server itself was at it.
fn thin_out(archive: &Path, gone: &HashSet<u32>) -> Result {
    let failed = |e: std::io::Error| Error::new(Errc::Io, e.to_string(), archive);
    let read = || -> Res<Header> {
        let file = Arc::new(kept::open(archive)?);
        Ok(newest(&file, file.size()?)?.0.header)
    };
    let header = read().map_err(|e| e.into_error(archive))?;
    let (path, mut stay) = (pages_of(archive), Vec::new());
    let all = each_page(archive, |record| {
        let page = record[8..].try_into().ok().and_then(|page| Ledger::of_page(page, &header, archive).ok()?);
        if page.is_some_and(|x| !gone.contains(&made_by(&x))) {
            stay.extend_from_slice(record);
        }
    });
    all.map_err(|e| e.into_error(&path))?;
    if stay.is_empty() {
        return Ok(());
    }
    let new = path.with_extension("pages-new");
    let mut file = Plain::create(&new).map_err(failed)?;
    file.write_all(&stay).and_then(|()| file.sync_all()).map_err(failed)?;
    drop(file);
    fs::rename(&new, &path).map_err(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everything_from_today_stays() {
        const HOUR: u64 = 60 * 60 * 10_000_000;
        let now = 1000 * 24 * HOUR;
        let version = |number, hours: u64| Version { number, created: now - hours * HOUR, ..Version::default() };
        let all = [version(1, 80), version(2, 79), version(3, 23), version(4, 22), version(5, 0)];
        let by_date = Keep { days: 7, ..Keep::default() };
        assert_eq!(
            too_old(&by_date, &all, true, now),
            by_date.gone(&all).into_iter().filter(|n| *n < 3).collect::<Vec<_>>()
        );
        assert!(
            too_old(&by_date, &all, true, now).len() < by_date.gone(&all).len(),
            "the rule alone takes some of today"
        );
        // two days later, only the last one of each day is left
        assert_eq!(too_old(&by_date, &all, true, now + 48 * HOUR), by_date.gone(&all));
        // whoever wants a number of versions gets that
        assert_eq!(too_old(&Keep { last: 1, ..Keep::default() }, &all, true, now), [1, 2, 3, 4]);
        // whoever has started one by hand finds it again
        let mut mine = all.clone();
        mine[0].comment = format!("Furl Backup 07{MANUAL}");
        assert_eq!(too_old(&Keep { last: 1, ..Keep::default() }, &mine, true, now), [2, 3, 4]);
        assert_eq!(too_old(&Keep { last: 1, ..Keep::default() }, &mine, false, now), [1, 2, 3, 4]);
        // a clock that was wrong
        let ahead = [Version { number: 1, created: now + 99 * HOUR, ..Version::default() }, version(2, 0)];
        assert!(too_old(&by_date, &ahead, true, now).is_empty());
        // for more than a week it was years ahead, and now it is right again: that doesn't take the place of the last seven days
        let wrong = (1..=8).map(|n| Version {
            number: n,
            created: now + (9000 + 24 * u64::from(n)) * HOUR,
            ..Version::default()
        });
        let right = (9..=20).map(|n| version(n, 24 * u64::from(20 - n)));
        let all: Vec<Version> = wrong.chain(right).collect();
        assert_eq!(too_old(&by_date, &all, true, now), [9, 10, 11, 12, 13]);
    }
}
