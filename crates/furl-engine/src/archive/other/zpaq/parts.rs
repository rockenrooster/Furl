//! Which files an archive lies in.
//!
//! zpaq writes every version into a file of its own if it is given a name like "backup_????.zpaq". Nothing in these files says that they belong together, and their names only say what they could belong to. What decides is whether each of them goes on where the one before
//! it ends: the number of its first piece fits, and it is newer.
//!
//! Whoever opens one of them gets all that is there, or hears which file is in the way: one that is missing, that nobody can open, or that belongs to something else. If nobody can tell, that is said as well.
use std::cell::OnceCell;
use std::path::{Path, PathBuf};

use super::super::volumes::{Known, Volumes};
use super::whole::Whole;
use super::{Inside, Journal, journal, stream};
use crate::archive::io::key_of;
use crate::base::heap::{self, Roomy};
use crate::base::{Fault, Res};
use crate::{Errc, Error, StopToken};

/// Files with a number in their names. Part 0 can be a list of what is in all others.
pub struct Series {
    before: String,
    after: String,
    /// How many digits the numbers have at least.
    digits: usize,
    /// Of the file that somebody has named.
    pub number: u32,
    /// Only some of the digits that stand together, as in "backup20260001.zpaq". That is a guess, see `Search::is_likely`.
    is_guess: bool,
}
impl Series {
    /// All that a file can be a part of, by its name. Any number in there may say which part it is, the last one most likely. With `*` in place of `?` numbers have only as many digits as they need. In each of these the file has its own name again, or somebody
    /// would get another one that he has not asked for.
    pub fn of(path: &Path) -> Vec<Self> {
        let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
        let (mut all, mut guesses, mut end) = (Vec::new(), Vec::new(), name.len());
        while let Some(last) = name[..end].rfind(|c: char| c.is_ascii_digit()) {
            let count = name[..=last].bytes().rev().take_while(u8::is_ascii_digit).count();
            let begin = last + 1 - count;
            for from in begin..=last {
                let text = &name[from..=last];
                let Ok(number) = text.parse() else { continue };
                let is_guess = from != begin;
                let to = if is_guess { &mut guesses } else { &mut all };
                let mut add = |digits| {
                    let (before, after) = (name[..from].into(), name[last + 1..].into());
                    to.push(Self { before, after, digits, number, is_guess });
                };
                add(text.len());
                if text.len() > 1 && !text.starts_with('0') {
                    add(1);
                }
            }
            end = begin;
        }
        // the one with the most digits first: it has room for the most parts
        all.append(&mut guesses);
        all
    }
    pub fn part(&self, path: &Path, number: u32) -> PathBuf {
        path.with_file_name(format!("{}{number:0width$}{}", self.before, self.after, width = self.digits))
    }
    /// All that are there, from the first one to that in front of the first gap.
    fn parts(&self, path: &Path) -> Vec<PathBuf> {
        let most = 10u32.saturating_pow(self.digits as u32);
        (1..).map_while(|n| Some(self.part(path, n)).filter(|p| (n < most || self.digits == 1) && p.exists())).collect()
    }
    /// The next ones that are there behind a certain one, however large the gap is. More than these nobody needs to see. `names`: what lies in the folder, if somebody may see that.
    fn later(&self, path: &Path, last: u32, names: Option<&[String]>) -> Vec<PathBuf> {
        const ENOUGH: usize = 10;
        let Some(names) = names else {
            // somebody may open files in there, but not see what there is
            let near = (last + 1..=last.saturating_add(ENOUGH as u32)).map(|n| self.part(path, n));
            return near.filter(|p| p.exists()).collect();
        };
        let (before, after) = (key_of(&self.before), key_of(&self.after));
        let number = |name: &str| -> Option<u32> {
            let name = key_of(name);
            let n = name.strip_prefix(&before)?.strip_suffix(&after)?.parse().ok()?;
            (n > last && key_of(&name_of(&self.part(path, n))) == name).then_some(n)
        };
        let mut all: Vec<u32> = Vec::new();
        for name in names {
            all.add_each(number(name));
        }
        all.sort_unstable();
        all.dedup();
        all.iter().take(ENOUGH).map(|&n| self.part(path, n)).collect()
    }
}
fn name_of(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// An archive that has been read, but for what makes a list of it.
pub struct Read {
    pub whole: Whole,
    pub inside: Inside,
    pub parts: Vec<PathBuf>,
    /// What there is to say about the newest versions, if they are not to be had, or if nobody can tell whether there are any.
    pub flaw: String,
    /// The same about what is missing in front of it. Of an index: why there is nothing else.
    pub lack: String,
}
impl Read {
    fn new(whole: Whole, inside: Inside, parts: Vec<PathBuf>) -> Self {
        Self { whole, inside, parts, flaw: String::new(), lack: String::new() }
    }
    fn journal(&self) -> Option<&Journal> {
        if let Inside::Journal(journal) = &self.inside { Some(journal) } else { None }
    }
}
/// What a file is by itself.
enum Place {
    /// The beginning of an archive, or all of it.
    First,
    /// Something is in front of it.
    Later,
    /// It looks like chance: it is encrypted with another password, or the key to it lies in the first part.
    Secret,
    /// Whatever it is, it is no archive.
    Other,
    /// The system does not open it, or does not read it.
    Closed,
}
/// What comes behind the last part that could be read.
enum Next {
    Missing,
    /// It does not go on where the last one has ended.
    Other,
    /// The system does not open it.
    Closed(Error),
}
/// A larger number is more likely a year or a date.
const MANY_PARTS: usize = 1000;
/// What should come in front of a file, if that is a later part by its name.
struct Front {
    first: PathBuf,
    /// How likely it is that this is the one: so many are there, and what the number looks like.
    rank: (usize, bool, bool),
    number: usize,
    /// The one that is in the way, and why nobody can read it. None: it belongs to something else.
    blame: PathBuf,
    why: Option<Error>,
}

/// Reads the archive that a file is, or that it is a part of.
pub fn read(path: &Path, password: &str, known: &Known, stop: &StopToken) -> Res<Read> {
    Search { path, password, known, stop, names: OnceCell::new() }.read()
}
struct Search<'a> {
    path: &'a Path,
    password: &'a str,
    known: &'a Known,
    stop: &'a StopToken,
    names: OnceCell<Option<Vec<String>>>,
}
impl Search<'_> {
    /// What lies in the folder. Many series ask for that, and it can be on another computer.
    fn names(&self) -> Option<&[String]> {
        let list = || {
            let folder = self.path.parent().filter(|x| !x.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let names = std::fs::read_dir(folder).ok()?;
            Some(heap::gather(names.flatten().filter_map(|x| x.file_name().into_string().ok())))
        };
        self.names.get_or_init(list).as_deref()
    }
    /// Whether only the last digits of a number say which part it is. Whoever keeps an archive for each day has files that look like this as well, so this file has to be what the number says, and another one has to go with it.
    fn is_likely(&self, series: &Series, parts: &[PathBuf], own: &Place) -> Res<bool> {
        Ok(match (series.number, own) {
            // `read_by_index` looks closer
            (0, Place::First) => !parts.is_empty(),
            (1, Place::First) => {
                for path in series.later(self.path, 1, self.names()) {
                    if matches!(self.place_of(&path)?, Place::Later | Place::Secret) {
                        return Ok(true);
                    }
                }
                false
            }
            (2.., Place::Later) => match parts.first() {
                Some(first) => matches!(self.place_of(first)?, Place::First),
                None => true,
            },
            // the key to it lies in the first part
            (2.., Place::Secret) => match parts.first().map(|x| Volumes::single(x, self.known)) {
                Some(Ok(first)) => match Whole::new(first, self.password, self.stop) {
                    Ok(first) => first.is_encrypted(),
                    Err(fault @ (Fault::Cancelled | Fault::NoMemory)) => return Err(fault),
                    Err(_) => false,
                },
                _ => false,
            },
            _ => false,
        })
    }
    /// The list of what is in all parts, if there is one beside these and it tells of them.
    fn index_of(&self, series: &Series, found: &Read) -> Res<Option<Read>> {
        let path = series.part(self.path, 0);
        if !path.exists() {
            return Ok(None);
        }
        let index = match (Search { path: &path, names: OnceCell::new(), ..*self }).alone() {
            Err(fault @ (Fault::Cancelled | Fault::NoMemory)) => return Err(fault),
            index => index.ok(),
        };
        let is_about = |x: &Read| {
            let all = found.journal();
            x.journal().filter(|x| x.is_index).zip(all).is_some_and(|(index, all)| index.is_about(all))
        };
        Ok(index.filter(is_about))
    }
    fn read(&self) -> Res<Read> {
        let is_program =
            || -> Res<bool> { Ok(Volumes::single(self.path, self.known)?.without_program()?.has_program()) };
        if Volumes::is_in_parts(self.path) || is_program()? {
            return self.alone();
        }
        // what somebody has read of it already
        let (mut by_itself, mut front, mut own) = (None::<Read>, None::<Front>, None::<Place>);
        for series in Series::of(self.path) {
            let (parts, number) = (series.parts(self.path), series.number as usize);
            let (count, part) = (parts.len(), |n: usize| series.part(self.path, n as u32));
            if series.is_guess {
                let own = match &own {
                    Some(own) => own,
                    None => own.insert(self.place_of(self.path)?),
                };
                if !self.is_likely(&series, &parts, own)? {
                    continue;
                }
            }
            if number > count {
                // The most of them that are there. Otherwise a year or a date is hardly the number of a part, and one with zeros in front most likely is.
                let has_zeros = series.digits > number.max(1).ilog10() as usize + 1;
                let rank = (count, number < MANY_PARTS, has_zeros);
                if front.as_ref().is_none_or(|x| x.rank < rank) {
                    let (first, blame) = (part(1), part(count + 1));
                    let why = Some(Error::new(Errc::NotFound, "", &blame));
                    front = Some(Front { first, rank, number, blame, why });
                }
                continue;
            }
            if number == 0 {
                // it may be the list of what is in all others
                if let Some(index) = by_itself.take().or_else(|| self.alone().ok()) {
                    match self.read_by_index(index, &series, parts)? {
                        (found, true) => return Ok(found),
                        (index, false) => by_itself = Some(index),
                    }
                }
                continue;
            }
            let (found, next) = self.read_parts(parts)?;
            let there = found.as_ref().map_or(0, |x| x.parts.len());
            match found.filter(|_| number <= there) {
                Some(mut found) => {
                    let index = self.index_of(&series, &found)?;
                    found.flaw = self.what_is_missed(&series, &found, &next, index.as_ref().and_then(Read::journal))?;
                    if there > 1 {
                        return Ok(found);
                    }
                    // so far it is only this one, but another number in its name may say more
                    if by_itself.as_ref().is_none_or(|x| x.flaw.is_empty()) {
                        by_itself = Some(found);
                    }
                }
                None if number > 1 => {
                    let why = if let Next::Closed(e) = next { Some(e) } else { None };
                    let rank = (count, true, true);
                    front = Some(Front { first: part(1), rank, number, blame: part(there + 1), why });
                }
                None => {}
            }
        }

        let found = match by_itself {
            Some(found) => Ok(found),
            None => self.alone(),
        };
        let lack = match &front {
            Some(x) => {
                let name = name_of(&x.blame);
                format!(
                    "\"{name}\" doesn't belong to this archive, so files and versions from the earlier parts are missing."
                )
            }
            None => {
                "This is only a later part of an archive. Files and versions from the earlier parts are missing.".into()
            }
        };
        match (found, front) {
            (Ok(found), front) if found.journal().is_some_and(|j| j.first_piece > 1) => match front.and_then(|x| x.why)
            {
                Some(why) => Err(why.into()),
                None => Ok(Read { lack, ..found }),
            },
            // The password can be right, but only the first part says how it is used.
            (Err(Fault::Error(e)), Some(front)) if e.code == Errc::WrongPassword => {
                let what = match Volumes::single(&front.first, self.known) {
                    Ok(first) => match Whole::new(first, self.password, self.stop) {
                        Ok(first) if first.is_encrypted() => {
                            return Err(front
                                .why
                                .unwrap_or_else(|| Error::new(Errc::NotFound, lack, self.path))
                                .into());
                        }
                        Err(fault @ (Fault::Cancelled | Fault::NoMemory)) => return Err(fault),
                        _ => return Err(Fault::Error(e)),
                    },
                    Err(x) if x.code != Errc::NotFound => "can't be opened",
                    // a year or a date is no number of a part
                    Err(_) if front.number < MANY_PARTS => "is missing",
                    Err(_) => return Err(Fault::Error(e)),
                };
                let detail = format!("The password is not correct, or \"{}\" {what}.", name_of(&front.first));
                Err(Error::new(Errc::WrongPassword, detail, self.path).into())
            }
            (found, _) => found,
        }
    }
    fn alone(&self) -> Res<Read> {
        let (whole, inside) = self.read_file(Volumes::open(self.path, self.known)?.without_program()?, &[])?;
        Ok(Read::new(whole, inside, vec![self.path.to_path_buf()]))
    }
    fn read_file(&self, file: Volumes, ends: &[u64]) -> Res<(Whole, Inside)> {
        let whole = Whole::new(file, self.password, self.stop)?;
        let inside = match journal::read(&whole, ends, self.stop)? {
            Some(journal) => Inside::Journal(journal),
            None => Inside::Stream(stream::read(&whole, self.stop)?),
        };
        Ok((whole, inside))
    }
    /// As far as each part goes on where the one before it ends. None if not even the first one is the beginning of an archive.
    fn read_parts(&self, mut parts: Vec<PathBuf>) -> Res<(Option<Read>, Next)> {
        let mut next = Next::Missing;
        let file = loop {
            match Volumes::of(&parts, self.known) {
                Ok(file) => break file,
                Err(e) => {
                    let at = parts.iter().position(|p| *p == e.path).unwrap_or(0);
                    parts.truncate(at);
                    next = Next::Closed(e);
                    if at == 0 {
                        return Ok((None, next));
                    }
                }
            }
        };
        let ends = file.ends().to_vec();
        let (whole, inside) = match self.read_file(file, &ends) {
            Err(Fault::Error(e)) if e.code == Errc::Io => return Ok((None, Next::Closed(*e))),
            Err(Fault::Error(_) | Fault::Damaged) => return Ok((None, Next::Other)),
            done => done?,
        };
        let found = Read::new(whole, inside, parts);
        let Some(journal) = found.journal() else {
            // older ones are never in parts
            return Ok((Some(found).filter(|x| x.parts.len() == 1), Next::Other));
        };
        let count = ends.partition_point(|&end| end < journal.end) + 1;
        if count == found.parts.len() || ends[count - 1] != journal.end || journal.is_unfinished {
            return Ok((Some(found), next));
        }
        let mut parts = found.parts;
        parts.truncate(count);
        let (whole, inside) = self.read_file(Volumes::of(&parts, self.known)?, &ends[..count])?;
        Ok((Some(Read::new(whole, inside, parts)), Next::Other))
    }
    /// All parts, if this is the index of them. Otherwise false, and what is there of it.
    fn read_by_index(&self, index: Read, series: &Series, parts: Vec<PathBuf>) -> Res<(Read, bool)> {
        let (Some(journal), Some(first)) = (index.journal().filter(|j| j.is_index), parts.first()) else {
            return Ok((index, false));
        };
        let first = name_of(first);
        let (found, next) = self.read_parts(parts)?;
        let is_closed = found.is_none() && matches!(next, Next::Closed(_));
        if let Some(mut found) = found.filter(|x| x.journal().is_some_and(|all| journal.is_about(all))) {
            found.flaw = self.what_is_missed(series, &found, &next, Some(journal))?;
            return Ok((found, true));
        }
        let what = if is_closed { "can't be opened" } else { "doesn't belong to it" };
        let lack = format!("This is only the index of a ZPAQ archive, and \"{first}\" {what}.");
        Ok((Read { lack, ..index }, false))
    }
    /// What there is to say about files that come later in a series. `index`: if somebody knows what all of them have.
    fn what_is_missed(&self, series: &Series, found: &Read, next: &Next, index: Option<&Journal>) -> Res<String> {
        let last = found.parts.len() as u32;
        let versions = found.journal().map_or(0, |j| j.versions.len());
        let (mut is_certain, mut doubt) = (index.is_some_and(|x| x.versions.len() > versions), String::new());
        for path in series.later(self.path, last, self.names()) {
            let what = match self.place_of(&path)? {
                // it has nothing to do with this one
                Place::First => continue,
                Place::Later => "",
                // the key to it lies in the first part
                Place::Secret if found.whole.is_encrypted() => "",
                Place::Secret => "is encrypted or damaged",
                Place::Other => "isn't a valid archive",
                Place::Closed => "can't be opened",
            };
            if what.is_empty() {
                is_certain = true;
                break;
            }
            if doubt.is_empty() {
                let name = name_of(&path);
                doubt = format!("\"{name}\" {what}, so Furl can't tell whether newer versions are missing.");
            }
        }
        let name = name_of(&series.part(self.path, last + 1));
        Ok(match next {
            _ if !is_certain => doubt,
            Next::Other => format!("\"{name}\" doesn't continue this archive, so newer versions are missing."),
            Next::Closed(_) => format!("\"{name}\" can't be opened, so newer versions can't be shown."),
            Next::Missing => format!("\"{name}\" is missing, so newer versions can't be shown."),
        })
    }
    fn place_of(&self, path: &Path) -> Res<Place> {
        let Ok(file) = Volumes::single(path, self.known) else { return Ok(Place::Closed) };
        if file.size() == 0 {
            // somebody has stopped before he had written anything
            return Ok(Place::First);
        }
        match Whole::new(file, self.password, self.stop) {
            Ok(whole) => {
                let is_later = journal::first_piece(&whole, self.stop)?.is_some_and(|n| n > 1);
                Ok(if is_later { Place::Later } else { Place::First })
            }
            Err(Fault::Error(e)) => Ok(match e.code {
                Errc::NotAnArchive => Place::Other,
                Errc::PasswordRequired | Errc::WrongPassword => Place::Secret,
                _ => Place::Closed,
            }),
            Err(fault) => Err(fault),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbered_files() {
        // the number of the file, the first part and a later one
        let some = |name: &str, guesses: bool| -> Vec<(u32, String, String)> {
            let path = Path::new("x").join(name);
            let name = |s: &Series, n| s.part(&path, n).file_name().unwrap().to_str().unwrap().to_string();
            let all = Series::of(&path);
            // every one of them has the file itself in its place
            assert!(all.iter().all(|s| s.part(&path, s.number) == path));
            // these only come when nothing else fits
            assert!(all.is_sorted_by_key(|s| s.is_guess));
            all.iter().filter(|s| s.is_guess == guesses).map(|s| (s.number, name(s, 1), name(s, 12345))).collect()
        };
        let of = |name: &str| some(name, false);
        let one = |n, a: &str, b: &str| (n, a.to_string(), b.to_string());
        assert_eq!(of("backup_0012.zpaq"), [one(12, "backup_0001.zpaq", "backup_12345.zpaq")]);
        assert_eq!(of("a7.zpaq"), [one(7, "a1.zpaq", "a12345.zpaq")]);
        // with as many digits as this one, or with as many as they need
        assert_eq!(of("a10.zpaq"), [one(10, "a01.zpaq", "a12345.zpaq"), one(10, "a1.zpaq", "a12345.zpaq")]);
        assert_eq!(of("a02.zpaq"), [one(2, "a01.zpaq", "a12345.zpaq")]);
        assert_eq!(of("a00.zpaq")[0].0, 0);
        // whatever else is in the name
        assert_eq!(of("ä7-3ö.zpaq"), [one(3, "ä7-1ö.zpaq", "ä7-12345ö.zpaq"), one(7, "ä1-3ö.zpaq", "ä12345-3ö.zpaq")]);
        assert_eq!(of("a_0002_x64.zpaq").last(), Some(&one(2, "a_0001_x64.zpaq", "a_12345_x64.zpaq")));
        assert_eq!(of("05"), [one(5, "01", "12345")]);
        assert_eq!(of("a.0003"), [one(3, "a.0001", "a.12345")]);
        assert!(of("backup.zpaq").is_empty() && of("a99999999999.zpaq").is_empty());
        // some of the digits belong to a year or a date
        let guess = |name: &str, number: u32| some(name, true).into_iter().find(|x| x.0 == number).unwrap();
        assert_eq!(of("a20260012.zpaq")[0], one(20_260_012, "a00000001.zpaq", "a00012345.zpaq"));
        assert_eq!(guess("a20260012.zpaq", 12), one(12, "a20260001.zpaq", "a202612345.zpaq"));
        assert_eq!(guess("a99999999999.zpaq", 9), one(9, "a99999999991.zpaq", "a999999999912345.zpaq"));
        assert_eq!(guess("2026-12-303 x64.zpaq", 3), one(3, "2026-12-301 x64.zpaq", "2026-12-312345 x64.zpaq"));
        assert!(some("a7.zpaq", true).is_empty() && some("backup.zpaq", true).is_empty());
    }
}
