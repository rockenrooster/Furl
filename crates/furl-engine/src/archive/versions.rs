//! Another version for an archive that keeps them: which files have changed, what is new about them, and in which order all of it goes to
//! the disk so that nothing can be lost. `ledger.rs` has what such an archive looks like.
use core::sync::atomic::{AtomicUsize, Ordering};
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::attributes::{NOT_SEEN, is_same_file, with_mark};
use super::container::{Container, Header};
use super::contents::{Family, thread_count};
use super::create::{
    Going, kind_of_new, leave_out_itself, leave_out_names, look_again, look_around, make_unique, refuse_password,
};
use super::decode::Ranges;
use super::index::{Group, Index, Item, any_between};
use super::inside::as_heard;
use super::io::{self, Copies, File, Found, Original, Refused, Scanned, There, is_about_refused};
use super::ledger::{
    Book, Edition, FIRST_DATA, Fresh, Ledger, MOST_SCATTERED, MOST_SHEETS, Scribe, Undo, VERSIONS, begin, begun,
    nothing_yet, put_in_order, settle, turn_page,
};
use super::older::{Older, Prints, READ_AT_MOST, Shelf, write_prints};
use super::progress::{Status, reporting};
use super::same::{self, Content};
use super::writer::{Place, Writer, Written};
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, attempt, lock};
use crate::base::{Fault, Res, trace};
use crate::image::Moment;
use crate::*;

/// In so many versions somebody looks for files that look like others, see `Twins`. A hard disk can take a hundredth of a second for each of them.
const LOOKS_BACK: usize = 100;
/// A list of files with more bytes than that is one of many thousands.
const LARGE_LIST: u64 = 4 << 20;
/// A file that is in doubt every time, and is no larger than that, is read every time.
const SMALL: u64 = 1 << 20;
/// Where so little is in doubt because one of several inputs is away, it is read, and nobody asks whether that is really necessary.
const FEW_FILES: usize = 1000;
const FEW_BYTES: u64 = 64 << 20;
/// From this Furl on, 1.7.0, the time of a version says whether somebody has looked at the disk for it, see `has_looked`.
const SAYS_WHO_LOOKED: u32 = 0x1_07_00;
/// From this Furl on, 1.7.2, nobody relies on what `Group::unsure` tells of.
const COMPARES_CONTENTS: u32 = 0x1_07_02;
/// The times of some disks are no more exact than that, in ticks of 100 ns.
const TWO_SECONDS: u64 = 20_000_000;

/// What the next version has.
#[derive(Clone, Copy)]
enum What<'a> {
    /// These files, and no others.
    Exactly,
    /// What the latest one has, with some changes.
    Changes(&'a UpdateRequest),
    /// What this finds instead of looking for files on the disk.
    Made(&'a (dyn Fn() -> Res<Vec<Found>> + Sync)),
}

/// Reads the beginning of a file: whether it is an archive that keeps versions. None: it is none of Furl's own kind at all.
pub fn keeps_versions(path: &Path) -> Option<bool> {
    Some(Header::read(&File::open(path).ok()?, 0, &Refused::together()).ok()?.keeps_versions)
}
/// Where in the stream files lie that up to 1.7.1 can have got other contents, because of the places of `Group::unsure`: those that have something copied from there, and packed files that are made again with notes from there. With more than 2 GB of new files nobody noticed, and the
/// archive does not say which of them that are. As long as they are on the disk, reading them once more puts it right.
fn made_of_unsure(groups: &[Group]) -> Ranges {
    let places: Vec<(u64, u64)> = heap::gather(groups.iter().filter_map(Group::unsure));
    let mut out = Ranges::default();
    if places.is_empty() {
        return out;
    }
    for g in groups {
        // what comes from there, and all of its own contents and notes as well if it is one of these groups
        let mut here = Ranges::default();
        let of_others = g.far_copies().filter(|c| any_between(&places, g.source_of(c), g.source_of(c) + c.size));
        of_others.for_each(|c| here.add(c.to, c.size));
        if g.unsure().is_some() {
            here.add(g.raw_size, g.opened);
        }
        here.each(0, g.raw_size, |at, size| out.add(g.start + at, size));
        for m in &g.remakes {
            if m.needs().iter().any(|&(at, size)| here.touches(at, size)) {
                out.add(g.start + m.to, m.end() - m.to);
            }
        }
    }
    out
}
/// Whether a file that is not found any more has been deleted since its folder was listed. If nobody finds the folder either, or what a link leads to, that may be because of a drive: then nobody knows.
fn is_deleted(path: &Path) -> bool {
    let is_gone = || std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == ErrorKind::NotFound);
    path.parent().is_some_and(Path::is_dir) && is_gone()
}
pub fn refused(why: &str, path: &Path) -> Fault {
    Error::new(Errc::InvalidArgument, why, path).into()
}

/// Files that were found, sorted out by what is known about them.
#[derive(Default)]
struct Sorted {
    /// Folders, and files that are as they were.
    items: Vec<Item>,
    /// Those to be read.
    changed: Vec<Found>,
    /// The version that has most of them, and its list.
    base: Option<(usize, Vec<Item>)>,
}

/// Names in the archive that several inputs have in common, like two folders called "jobs": their files come together there. One that is out of reach leaves its names to those of the others, and then no
/// name tells whose file the version before has.
#[derive(Default)]
struct Shared {
    /// How many inputs have this name.
    inputs: HashMap<String, usize>,
    /// Whether what one of them has can lie below another one's name at all.
    any: bool,
    /// What was found there, by its name. Folders count as well: one can have the name that a file had which is out of reach.
    files: HashMap<String, Candidate>,
}
/// Files whose names differ by a number alone: "a", "a (2)" and so on.
#[derive(Default)]
struct Looks {
    /// By size and date.
    seen: HashMap<(u64, u64), Look>,
    /// One has a number now that none had then.
    came: bool,
    /// A name that one had then is free now, so others may have moved up.
    went: bool,
}
#[derive(Default)]
struct Look {
    then: usize,
    now: usize,
    /// The contents that they had then, and whether some had others.
    first: Content,
    more: Vec<Content>,
    differs: bool,
}
impl Look {
    fn has(&self, x: &Content) -> bool {
        self.first == *x || self.more.contains(x)
    }
}
struct Candidate {
    source: PathBuf,
    /// Its name without a number.
    wants: String,
    /// What its folder says about it.
    size: u64,
    modified: u64,
}
impl Shared {
    fn of(inputs: &[Input]) -> Self {
        let mut x = Self::default();
        for name in inputs.iter().map(|input| io::key_of(&io::name_of(input))) {
            x.inputs.make_room();
            *x.inputs.entry(name).or_default() += 1;
        }
        x.any = inputs.len() > 1 && x.inputs.keys().any(|name| x.count(name) > 1);
        x
    }
    /// How many inputs can have something of this name.
    fn count(&self, key: &str) -> usize {
        let several = self.wanted_by_several(key).and_then(|name| self.inputs.get(&name));
        ways_to(key).filter_map(|name| self.inputs.get(name)).chain(several).sum()
    }
    fn has(&self, key: &str) -> bool {
        self.any && self.count(key) > 1
    }
    /// The same for anything that lies in there. A whole drive has no name of its own, and what is in it can share its name with another input.
    fn has_some_in(&self, key: &str) -> bool {
        self.has(key) || self.any && self.inputs.keys().any(|name| name != key && ways_to(name).any(|x| x == key))
    }
    /// If several inputs are files of the same name, all but one of them are called "a (2)" and so on. No input has that name, so this says which one it was.
    fn wanted_by_several(&self, key: &str) -> Option<String> {
        if !self.any {
            return None;
        }
        without_number(key).filter(|name| self.inputs.get(name).is_some_and(|n| *n > 1))
    }
    /// The name that a missing input has in common with others, if it is one that files get numbers for. It may have been called like that from the beginning, with the number.
    fn family_of_missing(&self, key: &str) -> Option<String> {
        let own = || self.inputs.get(key).is_some_and(|n| *n > 1).then(|| key.to_string());
        if self.any { self.wanted_by_several(key).or_else(own) } else { None }
    }
    /// What the files of a version look like, and those of now, by the names that they share but for a number. `same`: finds out which of these have the same contents.
    fn looks(
        &self, list: &[Item], before: &HashMap<String, usize>, same: impl FnOnce(Vec<Content>) -> Res<Same>,
    ) -> Res<HashMap<String, Looks>> {
        let mut all: HashMap<String, Looks> = HashMap::new();
        if !self.any {
            return Ok(all);
        }
        let mut alike: Vec<Content> = Vec::new();
        for (key, x) in before.iter().map(|(key, &i)| (key, &list[i])) {
            all.make_room();
            let looks = all.entry(without_number(key).unwrap_or_else(|| key.clone())).or_default();
            looks.seen.make_room();
            let now = Content::of(x);
            let look =
                looks.seen.entry((x.size, x.modified)).or_insert_with(|| Look { first: now, ..Default::default() });
            look.then += 1;
            looks.went |= !self.files.contains_key(key);
            if now != look.first {
                look.more.add(now);
                alike.add_each([look.first, now]);
            }
        }
        for (key, file) in &self.files {
            all.make_room();
            let looks = all.entry(without_number(key).unwrap_or_else(|| key.clone())).or_default();
            looks.came |= !before.contains_key(key) && *key != io::key_of(&file.wants);
            looks.seen.make_room();
            looks.seen.entry((file.size, file.modified)).or_default().now += 1;
        }
        // Many files are really called "a (1)", and `is_certain` looks for these under "a (1)" and "a". There can be copies of them that lie elsewhere in the stream.
        let mut copies: Vec<(String, &Item)> = Vec::new();
        for (key, x) in before.iter().map(|(key, &i)| (key, &list[i])) {
            for name in all.contains_key(key).then(|| key.clone()).into_iter().chain(shorter_names(key)) {
                let look = all.get(&name).and_then(|looks| looks.seen.get(&(x.size, x.modified)));
                if let Some(look) = look.filter(|look| look.then != 0 && !look.has(&Content::of(x))) {
                    alike.add_each([look.first, Content::of(x)]);
                    copies.add((name, x));
                }
            }
        }
        if !alike.is_empty() {
            let same = same(alike)?;
            for look in all.values_mut().flat_map(|looks| looks.seen.values_mut()) {
                look.differs = look.more.iter().any(|x| !same.are(x, &look.first));
            }
            for (name, x) in copies {
                let look = all.get_mut(&name).and_then(|looks| looks.seen.get_mut(&(x.size, x.modified)));
                if let Some(look) = look.filter(|look| same.are(&Content::of(x), &look.first)) {
                    look.more.add(Content::of(x));
                }
            }
        }
        Ok(all)
    }
    /// Whether a file is as the version before has it, if size and date say so. In that version its name may have been that of another input's file, and files that come from the same place often have the same date. So
    /// that is only certain if all copies that look like this have the same contents, if there are no more files now that do, and if no numbers have moved.
    /// `lacks`: something was out of reach when that version was made, so some names in there may be those of others. `in_doubt`: it may be of a Furl that did not know all this.
    fn is_certain(&self, key: &str, x: &Item, looks: &HashMap<String, Looks>, lacks: bool, in_doubt: bool) -> bool {
        let Some(file) = self.files.get(key) else { return true };
        if in_doubt {
            return false;
        }
        let (mut then, mut now) = (0, 0);
        let has_number = key != io::key_of(&file.wants);
        // a file that is really called "a (2)" can have the name that one had who is called "a", and has another number now
        let mut wants = Some(io::key_of(&file.wants));
        while let Some(name) = wants {
            if let Some(looks) = looks.get(&name) {
                if looks.came || (looks.went && has_number) {
                    return false;
                }
                if let Some(look) = looks.seen.get(&(x.size, x.modified)) {
                    if look.differs || (look.then != 0 && !look.has(&Content::of(x))) {
                        return false;
                    }
                    (then, now) = (then + look.then, now + look.now);
                }
            }
            wants = without_number(&name);
        }
        now <= then && (now < 2 || !lacks)
    }
    /// They may be others than their folders have said.
    fn look_again(&mut self, found: &[Found]) {
        for f in found.iter().filter(|_| self.any) {
            if let Some(x) = self.files.get_mut(&io::key_of(&f.name)) {
                (x.size, x.modified) = (f.size, f.modified);
            }
        }
    }
    /// `renamed`: the names that some of these files wanted, see `make_unique`.
    fn add(&mut self, found: &[Found], renamed: &HashMap<String, String>) {
        for f in found.iter().filter(|_| self.any) {
            let key = io::key_of(&f.name);
            let wants = renamed.get(&key).unwrap_or(&f.name).clone();
            if self.count(&io::key_of(&wants)) > 1 {
                self.files.make_room();
                self.files.entry(key).or_insert(Candidate {
                    source: f.source.clone(),
                    wants,
                    size: f.size,
                    modified: f.modified,
                });
            }
        }
    }
}
/// What `io::numbered` has made this name of, if it can have.
fn without_number(key: &str) -> Option<String> {
    let name = key.rfind('/').map_or(0, |i| i + 1);
    let end = key.rfind('.').filter(|&dot| dot > name).unwrap_or(key.len());
    let (front, number) = key[..end].strip_suffix(')')?.rsplit_once(" (")?;
    let is_number = !number.is_empty() && number.bytes().all(|x| x.is_ascii_digit());
    (is_number && front.len() > name).then(|| format!("{front}{}", &key[end..]))
}
/// Files that look alike and are not: versions of the archive have had several contents under one name, all as large and as old as the others. So size and date do not say which of these a file has now. That happens if other
/// folders are given than before, as no version says where its files came from: with "A/jobs" and "B/jobs", "jobs/a" is the file of the first one, and with "B/jobs" alone it is that of the other one. Or somebody has changed a
/// file and put its date back.
#[derive(Default)]
struct Twins {
    /// By name without a number, size and date. Whether a file with a number was among them, so that a version has had several of these at the same time.
    all: HashMap<String, HashMap<(u64, u64), bool>>,
}
impl Twins {
    /// `latest`: the files of the last version, `names`: where to find them there. `others`: what older versions have beside these, see `Work::beside`.
    fn new(
        latest: &[Item], names: &HashMap<String, usize>, others: &[Item], same: impl FnOnce(Vec<Content>) -> Res<Same>,
    ) -> Res<Self> {
        let others: Vec<(String, &Item)> = heap::gather(others.iter().map(|x| (io::key_of(&x.path), x)));
        let mut known: HashSet<&str> = HashSet::new();
        for (key, _) in &others {
            known.make_room();
            known.insert(key);
        }
        // The name that a file wanted, if another one had that. Without such a file it has always been called like that: whole folders are full of "a (1)", "a (2)" and so on.
        let wanted =
            |key: &str| shorter_names(key).filter(|name| names.contains_key(name) || known.contains(&name[..])).last();
        let mut alike: HashMap<(String, u64, u64), (bool, Vec<Content>)> = HashMap::new();
        let numbered = names.iter().filter_map(|(key, &i)| Some((wanted(key)?, true, &latest[i])));
        let older = others.iter().map(|(key, x)| match wanted(key) {
            Some(name) => (name, true, *x),
            None => (key.clone(), false, *x),
        });
        for (name, has_number, x) in numbered.chain(older).filter(|(.., x)| x.size != 0) {
            alike.make_room();
            let (any_number, all) = alike.entry((name, x.size, x.modified)).or_default();
            *any_number |= has_number;
            all.add(Content::of(x));
        }
        for ((name, size, modified), (_, all)) in &mut alike {
            let itself = names.get(name).map(|&i| &latest[i]);
            all.add_each(itself.filter(|x| (x.size, x.modified) == (*size, *modified)).map(Content::of));
        }
        alike.retain(|_, (_, all)| all.iter().any(|x| *x != all[0]));
        let mut twins = Self::default();
        if alike.is_empty() {
            return Ok(twins);
        }
        let same = same(heap::gather(alike.values().flat_map(|(_, all)| all).copied()))?;
        alike.retain(|_, (_, all)| all.iter().any(|x| !same.are(x, &all[0])));
        for ((name, size, modified), (any_number, _)) in alike {
            twins.all.make_room();
            let looks = twins.all.entry(name).or_default();
            looks.make_room();
            looks.insert((size, modified), any_number);
        }
        Ok(twins)
    }
    /// `same_folder`: it lies in the folder that this version has seen, and nothing has come or gone there since. Then it is the same file, but for those of which there have been several at the same time. A small one is read all the
    /// same, as some folders have dates that say nothing.
    fn has(&self, key: &str, x: &Item, same_folder: bool) -> bool {
        let is_one = |name: &str| {
            let any_number = self.all.get(name).and_then(|looks| looks.get(&(x.size, x.modified)));
            any_number.is_some_and(|any| *any || !same_folder || x.size < SMALL)
        };
        !self.all.is_empty() && (is_one(key) || shorter_names(key).any(|name| is_one(&name)))
    }
}
/// Whether somebody has looked for this version how all of its files are on the disk. If files were only added to it or taken out of it, all others are as in the version before, and nobody has looked at them: then its time is an odd
/// number of the smallest steps there are. Before Furl 1.7 that number said nothing, and a file that had changed was missed if it had kept its size and date.
fn has_looked(version: &Edition) -> bool {
    version.by >= SAYS_WHO_LOOKED && version.about.created % 2 == 0
}
/// When the contents of all files have come into the archive, by where they begin in the stream. As long as nobody has looked at everything since, that is all that is certain about them. 0, or not in there: nobody can tell.
fn when_read(c: &Container) -> Res<HashMap<u64, u64>> {
    let mut all: HashMap<u64, u64> = HashMap::new();
    for (k, version) in c.book.as_ref().unwrap().versions.iter().enumerate() {
        // if the versions before this one have gone, it has files that were read for one of them, and nobody knows when
        let is_left_over = k == 0 && version.about.number != 1 && !has_looked(version);
        let when = if is_left_over { 0 } else { version.about.created };
        let list = match c.new_in(k) {
            Err(Fault::Damaged) => return Ok(HashMap::new()),
            list => list?,
        };
        for x in list.iter().filter(|x| !x.folder && x.size != 0) {
            all.make_room();
            all.entry(x.start).or_insert(when);
        }
    }
    Ok(all)
}
/// Of several folders with the same name the first one counts, and its date says whose files lie in there. If nobody can look into that one, they are the files of another one, and so it has to be the date of that. Both can have the
/// same date as well, and then nothing says whose files the version before has. So all that lies in there is read. `places`: what is out of reach.
fn leave_out_closed(found: &mut Vec<Found>, places: &[(String, PathBuf)]) {
    let mut closed: HashSet<&Path> = HashSet::new();
    for (_, path) in places {
        closed.make_room();
        closed.insert(path);
    }
    let is_closed = |f: &Found| f.folder && closed.contains(f.source.as_path());
    // whether there is another one of that name
    let mut names: HashMap<String, bool> = HashMap::new();
    for f in found.iter().filter(|f| is_closed(f)) {
        names.make_room();
        names.insert(io::key_of(&f.name), false);
    }
    if names.is_empty() {
        return;
    }
    for f in found.iter().filter(|f| f.folder && !is_closed(f)) {
        if let Some(other) = names.get_mut(&io::key_of(&f.name)) {
            *other = true;
        }
    }
    found.retain(|f| !is_closed(f) || !names[&io::key_of(&f.name)]);
    let mut several = Family::default();
    names.iter().filter(|x| *x.1).for_each(|(name, _)| several.add(name));
    if !several.is_empty() {
        found.iter_mut().filter(|f| !f.folder).for_each(|f| f.unsure |= several.has(&io::key_of(&f.name)));
    }
}
/// Folders that somebody has exchanged: at least half of what is in there is something else than before, although nothing has happened to
/// these files since then. All in there is read, as a mark has few bits, and one of these files can look like the one that was there.
#[derive(Default)]
struct Exchanged(HashMap<String, bool>);
impl Exchanged {
    /// With so many more files that are the same than others, that is no accident, and nobody has to ask what lies around this folder.
    const CERTAIN: i64 = 3;

    /// `is_same`: None if nobody knows, or if a file has only come there now.
    fn find(files: &[(String, Found)], is_same: impl Fn(&str, &Found) -> Option<bool>) -> Self {
        /// Each file has a vote, and so has each folder in there.
        #[derive(Default)]
        struct Votes {
            sum: i64,
            is_disputed: bool,
        }
        impl Votes {
            fn add(&mut self, is_same: bool) {
                self.sum += if is_same { 1 } else { -1 };
                self.is_disputed |= !is_same;
            }
        }
        let mut all: HashMap<&str, Votes> = HashMap::new();
        for (key, f) in files {
            if let Some(is_same) = is_same(key, f) {
                all.make_room();
                all.entry(folder_of(key)).or_default().add(is_same);
            }
        }
        if !all.values().any(|votes| votes.is_disputed) {
            return Self::default();
        }
        // The innermost ones first. Those that somebody has given are asked by themselves: they need not have anything to do with each other.
        let depth = |folder: &str| folder.matches('/').count();
        let mut levels: Vec<Vec<&str>> = Vec::new();
        for folder in all.keys() {
            while levels.len() <= depth(folder) {
                levels.add(Vec::new());
            }
            levels[depth(folder)].add(folder);
        }
        let mut known = HashMap::new();
        while let Some(level) = levels.pop() {
            for folder in level {
                let votes = &all[folder];
                let is_another = votes.is_disputed && votes.sum <= 0;
                if is_another || votes.sum >= Self::CERTAIN {
                    known.make_room();
                    known.insert(folder.to_string(), is_another);
                }
                if let Some(above) = levels.last_mut() {
                    all.make_room();
                    let votes = all.entry(folder_of(folder)).or_insert_with_key(|key| {
                        above.add(key);
                        Votes::default()
                    });
                    votes.add(!is_another);
                }
            }
        }
        Self(known)
    }
    /// Whether this file lies in one. A folder with next to nothing in it says little by itself. Then it counts what is around it.
    fn has(&self, key: &str) -> bool {
        let mut folder = folder_of(key);
        while !self.0.is_empty() {
            match self.0.get(folder) {
                Some(is_another) => return *is_another,
                None if folder.contains('/') => folder = folder_of(folder),
                None => break,
            }
        }
        false
    }
}
/// What nobody has looked at for a version with these files.
fn not_seen(list: &[Item]) -> Family {
    let mut all = Family::default();
    list.iter().filter(|x| x.attributes & NOT_SEEN != 0).for_each(|x| all.add(&x.path));
    all
}
/// Writes down for the next version what nobody has looked at for this one. Otherwise that would take the files for certain if size and date are the same, although they may have changed before.
/// A folder speaks for everything in it. `there`: where the files are in the list, `stays`: whether this is one of those, `is_closed`: whether a folder is there, but nobody could look into it.
fn note_not_seen(
    items: &mut [Item], there: &HashMap<String, usize>, stays: impl Fn(&str, usize) -> bool,
    is_closed: impl Fn(&str) -> bool,
) {
    let mut folders: HashMap<&str, usize> = HashMap::new();
    for (key, &i) in there.iter().filter(|(_, i)| items[**i].folder) {
        if stays(key, i) || is_closed(key) {
            folders.make_room();
            folders.insert(key, i);
        }
    }
    for (key, &i) in there.iter().filter(|(key, i)| stays(key, **i)) {
        let above = ways_to(folder_of(key)).find_map(|name| folders.get(name).copied());
        items[above.unwrap_or(i)].attributes |= NOT_SEEN;
    }
}
/// The folder that something lies in. Empty if it lies in none.
fn folder_of(key: &str) -> &str {
    key.rsplit_once('/').map_or("", |x| x.0)
}
/// All that `io::numbered` can have made this name of, one number less each time.
fn shorter_names(key: &str) -> impl Iterator<Item = String> {
    core::iter::successors(without_number(key), |name| without_number(name))
}
/// The names of all folders that something lies in, the empty one first, and its own.
fn ways_to(key: &str) -> impl Iterator<Item = &str> {
    let above = key.match_indices('/').map(|(at, _)| &key[..at]);
    core::iter::once("").chain(above).chain((!key.is_empty()).then_some(key))
}

/// The files of a new version, to which some of the one before come that have to stay.
struct Staying<'a> {
    items: &'a mut Vec<Item>,
    /// By their names.
    there: HashMap<String, usize>,
    /// Where they begin in the stream: no two of them lie at the same place.
    starts: HashSet<u64>,
    /// How many there are of the new version itself. Behind these come those that stay.
    new: usize,
    /// The first name for which something stays.
    first: Option<String>,
    /// For files that cannot be read and of which the version before has nothing: all names that they can have had.
    without: Vec<Vec<String>>,
    same: &'a Same,
}
impl<'a> Staying<'a> {
    fn new(items: &'a mut Vec<Item>, same: &'a Same) -> Self {
        let (mut there, mut starts) = (HashMap::new(), HashSet::new());
        for (i, x) in items.iter().enumerate() {
            there.make_room();
            there.insert(io::key_of(&x.path), i);
            if !x.folder && x.size != 0 {
                starts.make_room();
                starts.insert(x.start);
            }
        }
        let new = items.len();
        Self { items, there, starts, new, first: None, without: Vec::new(), same }
    }
    /// `why`: the name of what is out of reach. The name must be free. If another file has these very contents, that is all that can be had, but the versions before stay.
    fn add(&mut self, path: &str, x: &Item, why: &str) {
        self.first.get_or_insert_with(|| why.to_string());
        self.starts.make_room();
        if !x.folder && x.size != 0 && !self.starts.insert(x.start) {
            return;
        }
        self.there.make_room();
        self.there.insert(io::key_of(path), self.items.len());
        self.items.add(Item { path: path.into(), ..x.clone() });
    }
    fn is_the_same(&self, i: usize, x: &Item) -> bool {
        let new = &self.items[i];
        !new.folder && self.same.are(&Content::of(new), &Content::of(x))
    }
    /// Under the first of these names that is free, unless one of them has the same contents. `files`: how many can have wanted this name. If twice as many have stayed already that are not there otherwise,
    /// this is what some file was before it changed, which is no loss, and there would be more of them every time.
    fn add_beside(&mut self, names: &[String], x: &Item, why: &str, files: usize) {
        let (mut free, mut new, mut stay) = (None, Vec::new(), Vec::new());
        for name in names {
            match self.there.get(&io::key_of(name)) {
                Some(&i) if self.is_the_same(i, x) => return,
                Some(&i) if i < self.new => new.add(i),
                Some(&i) => stay.add(i),
                None => _ = free.get_or_insert(name),
            }
        }
        stay.retain(|&i| !new.iter().any(|&other| self.is_the_same(other, &self.items[i])));
        self.first.get_or_insert_with(|| why.to_string());
        if stay.len() < 2 * files
            && let Some(name) = free
        {
            self.add(name, x, why);
        }
    }
}
/// "a", "a (2)" and so on: the names that several files can have got which wanted the same one. Some in between may be free by now, and others are really called like this.
fn family(path: &str, files: usize, is_known: impl Fn(&str) -> bool) -> Vec<String> {
    let mut names = vec![path.to_string()];
    let mut in_vain = 0;
    while in_vain <= files {
        let name = io::numbered(path, names.len() as u32 + 1);
        in_vain = if is_known(&io::key_of(&name)) { 0 } else { in_vain + 1 };
        names.add(name);
    }
    names
}

/// Names in the archive for which the last good copy has to stay.
#[derive(Default)]
struct Unread {
    /// What is missing, or nobody could look into: with everything below it.
    folders: Family,
    /// Files that were there when their folder was listed.
    files: HashMap<String, String>,
    /// A whole drive has no name of its own. Everything outside the other inputs belongs to it.
    drive: bool,
    named: Family,
    /// Of inputs that are missing: names that they share with others, see `Shared::family_of_missing`.
    families: HashSet<String>,
    /// Where all of them are on the disk.
    places: Vec<(String, PathBuf)>,
    /// Links to folders that are packed under another name, and where they are on the disk.
    elsewhere: HashMap<String, PathBuf>,
    /// See `Scanned`.
    declined: HashSet<OsString>,
    refused: Family,
    shared: Shared,
}
impl Unread {
    /// What was not there, or could not be listed. A link that leads to nothing is one of these: most likely it leads to a drive that is missing.
    fn missed(&mut self, name: &str, path: &Path) {
        if name.is_empty() {
            self.drive = true;
        } else {
            self.folders.add(name);
        }
        self.places.add((io::key_of(name), path.into()));
    }
    /// Of several links that lead to the same place only one is followed, and that may be another one than for the version before. If something in there is out of reach now, or cannot be read, that version
    /// has it under a name where nobody has looked. What is left out by its name, or because of where a link leads, stays out on that way as well. Returns the first of what cannot stay under that name, because its place in the stream `is_taken` by another file with the same contents.
    fn look_elsewhere(
        &mut self, previous: &[Item], exclude: &[String], mut is_taken: impl FnMut(&Item) -> bool,
    ) -> Option<PathBuf> {
        if self.places.is_empty() || self.elsewhere.is_empty() {
            return None;
        }
        // as they are really called, whichever way leads there
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        let mut unread: HashSet<PathBuf> = HashSet::new();
        for path in self.places.iter().filter_map(|(_, path)| real(path)) {
            unread.make_room();
            unread.insert(path);
        }
        let is_unread = |path: &Path| {
            !unread.is_empty() && real(path).is_some_and(|path| path.ancestors().any(|x| unread.contains(x)))
        };
        let mut lost = None;
        let (links, mut reached) = (self.other_ways(), HashSet::new());
        for x in previous {
            let key = io::key_of(&x.path);
            if !links.has(&key) || self.below(&key) {
                continue;
            }
            // from the link on, every step has to lead somewhere
            let mut path: Option<PathBuf> = None;
            let ends = key.match_indices('/').map(|(at, _)| at).chain([key.len()]);
            for (end, leaf) in ends.zip(x.path.split('/')) {
                let name = &key[..end];
                match &mut path {
                    None => path = self.elsewhere.get(name).cloned(),
                    Some(path) => {
                        let is_declined = |folder: &Path| {
                            real(folder).is_some_and(|x| self.declined.contains(&io::key_of_path(&x.join(leaf))))
                        };
                        if !reached.contains(name)
                            && (io::is_excluded(leaf.as_ref(), exclude)
                                || (!self.declined.is_empty() && is_declined(path)))
                        {
                            break;
                        }
                        path.push(leaf);
                        if reached.contains(name) {
                            continue;
                        }
                        if path.exists() {
                            if is_unread(path) {
                                let path = path.clone();
                                if is_taken(x) {
                                    lost.get_or_insert(path);
                                } else {
                                    self.missed(name, &path);
                                }
                                break;
                            }
                            reached.make_room();
                            reached.insert(name.to_string());
                            continue;
                        }
                        // a link that is there, but leads nowhere, or a drive that has gone since then
                        if !is_deleted(path) {
                            let path = path.clone();
                            self.missed(name, &path);
                        }
                        break;
                    }
                }
            }
        }
        lost
    }
    /// What lies below links to folders that are packed under another name.
    fn other_ways(&self) -> Family {
        let mut links = Family::default();
        self.elsewhere.keys().for_each(|name| links.add(name));
        links
    }
    /// Whether something is out of reach whose files can have names in common with those of another input.
    fn has_shared(&self) -> bool {
        self.places.iter().any(|(name, _)| self.shared.has_some_in(name))
    }
    fn unreadable(&mut self, name: String, path: &Path) {
        let key = io::key_of(&name);
        self.places.add((key.clone(), path.into()));
        self.files.make_room();
        self.files.insert(key, name);
    }
    fn below(&self, key: &str) -> bool {
        self.folders.has(key) || (self.drive && !self.named.has(key)) || self.below_with_number(key)
    }
    /// A file that is an input itself is missing, and shares its name with others: then its last copy may be the one with a number.
    fn below_with_number(&self, key: &str) -> bool {
        self.shared.wanted_by_several(key).is_some_and(|name| self.families.contains(&name))
    }
    /// Why nobody has this file, or what is in this folder: what is missing, by its name in the archive and on the disk.
    fn reason_of(&self, key: &str) -> Option<&(String, PathBuf)> {
        let is_in = |folder: &str, key: &str| {
            folder.is_empty() || key.strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        let other = self.shared.wanted_by_several(key);
        let is_it = |name: &str| is_in(name, key) || other.as_ref().is_some_and(|key| is_in(name, key));
        self.places.iter().find(|(name, _)| is_it(name))
    }

    /// Where on the disk these files should be, which stay because they are out of reach. Only if that is certain, as people rely on it: of several inputs that are called the same, one may never have been in the archive.
    fn places_of(&self, staying: &[Item]) -> Vec<PathBuf> {
        let is_of_several = |name: &str| {
            let inputs = ways_to(name).filter(|x| !x.is_empty()).filter_map(|x| self.shared.inputs.get(x));
            inputs.sum::<usize>() > 1 || self.shared.wanted_by_several(name).is_some()
        };
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (name, _)) in self.places.iter().enumerate().filter(|_| !staying.is_empty()) {
            // a file that was there when its folder was listed is another matter
            if self.files.contains_key(name) || !is_of_several(name) {
                by_name.make_room();
                by_name.entry(name).or_default().add(i);
            }
        }
        let mut is_one = heap::filled(false, self.places.len());
        for x in staying {
            let key = io::key_of(&x.path);
            let several = self.shared.wanted_by_several(&key);
            let names = ways_to(&key).chain(several.iter().flat_map(|key| ways_to(key)));
            // what belongs to another input does not come from a whole drive, which has no name
            let names = names.filter(|name| !name.is_empty() || !self.named.has(&key));
            names.filter_map(|name| by_name.get(name)).flatten().for_each(|&i| is_one[i] = true);
        }
        heap::gather(self.places.iter().zip(is_one).filter(|x| x.1).map(|((_, path), _)| path.clone()))
    }

    /// Whether it lies below something that is missing, but is left out by its name now. Nobody has looked there, so nothing has left it out so far.
    fn is_excluded(&self, key: &str, path: &str, exclude: &[String]) -> bool {
        let has_one = |path: &str| path.split('/').any(|leaf| exclude.iter().any(|p| io::wildcard_match(p, leaf)));
        // what stands before that is the name of an input, or was found when it was not left out
        let rest = |place: &str| match place.split('/').filter(|x| !x.is_empty()).count() {
            0 => Some(path),
            n => path.match_indices('/').nth(n - 1).map(|(at, _)| &path[at + 1..]),
        };
        // Somebody has just said no to the link that led there, and be it that the drive has gone since then. But another input can have a file of that name.
        if self.refused.has(key) && !self.shared.has(key) {
            return true;
        }
        has_one(path) && self.reason_of(key).and_then(|(name, _)| rest(name)).is_some_and(has_one)
    }

    /// The open index has the latest contents, also when an ordinary archive becomes version 1.
    /// The base chosen to store the differences may be much older. Returns the first of what the new version has from there.
    /// `same`: what is known about the contents of all files whose names several inputs have. `older`: calls the function for the lists of all other versions, until it says yes.
    fn keep_unread(
        &self, previous: &[Item], items: &mut Vec<Item>, exclude: &[String], same: &Same,
        older: &dyn Fn(&mut dyn FnMut(&[Item]) -> bool) -> bool,
    ) -> Option<String> {
        if self.places.is_empty() {
            return None;
        }
        let mut new = Staying::new(items, same);
        // where something is out of reach, by its name
        let mut places: HashMap<String, Vec<&Path>> = HashMap::new();
        for (name, path) in self.places.iter().filter(|_| self.shared.any) {
            places.make_room();
            places.entry(name.clone()).or_default().add(path);
            if let Some(family) = self.shared.wanted_by_several(name) {
                places.make_room();
                places.entry(family).or_default().add(path);
            }
        }
        // Whether the new version has a file of this name that does not come from there.
        let is_from_elsewhere = |key: &str| {
            let several = self.shared.wanted_by_several(key);
            let there = || ways_to(key).chain(several.as_deref()).filter_map(|name| places.get(name)).flatten();
            self.shared.files.get(key).is_some_and(|file| there().any(|path| !file.source.starts_with(path)))
        };
        // those whose names belong to files of other inputs now
        let mut displaced: Vec<(&Item, String)> = Vec::new();
        for x in previous {
            let key = io::key_of(&x.path);
            // of files that share their names with others it takes more to say what they were called, see below
            let name = self.files.get(&key).filter(|_| !x.folder && !self.shared.files.contains_key(&key));
            if name.is_none() && (!self.below(&key) || self.is_excluded(&key, &x.path, exclude)) {
                continue;
            }
            match new.there.get(&key) {
                // One of several files is missing, and what this one was called goes to another one now. That has the number less.
                None if !self.folders.has(&key) && self.has_another_name(&new, &key, x) => {}
                None => new.add(name.unwrap_or(&x.path), x, &key),
                Some(&i) if !x.folder && !new.is_the_same(i, x) && is_from_elsewhere(&key) => {
                    displaced.add((x, key));
                }
                _ => {}
            }
        }
        for (x, key) in displaced {
            let wants = &self.shared.files[&key].wants;
            let most = self.shared.count(&io::key_of(wants));
            new.add_beside(&family(wants, most, |key| new.there.contains_key(key)), x, &key, most);
        }
        self.keep_shared(previous, &mut new);
        // The version before has nothing of some file, but an earlier one had more files of these names than there are now: then it is most likely in there, and versions must not go. Up to 1.5.6 some got lost on the way.
        if new.first.is_none() && !new.without.is_empty() {
            let there = |names: &[String], has: &dyn Fn(&str) -> bool| names.iter().filter(|name| has(name)).count();
            let now: Vec<usize> = new
                .without
                .iter()
                .map(|names| there(names, &|x| new.there.get(x).is_some_and(|&i| !new.items[i].folder)))
                .collect();
            let mut lost = None;
            older(&mut |list| {
                let mut files = HashSet::new();
                for x in list.iter().filter(|x| !x.folder) {
                    files.make_room();
                    files.insert(io::key_of(&x.path));
                }
                lost = new.without.iter().zip(&now).find(|(names, now)| there(names, &|x| files.contains(x)) > **now);
                lost.is_some()
            });
            let known = |names: &Vec<String>| names.iter().find(|name| self.files.contains_key(*name)).cloned();
            new.first = lost.and_then(|(names, _)| known(names));
        }
        if new.items.len() > new.new {
            // if several inputs have a folder of this name, the files of the others in there have been seen
            let is_closed = |key: &str| self.folders.has(key) && !self.shared.has(key);
            note_not_seen(new.items, &new.there, |_, i| i >= new.new, is_closed);
        }
        new.first
    }
    /// Whether a file that several inputs have is in the new version under one of the names that these can get.
    fn has_another_name(&self, new: &Staying, key: &str, x: &Item) -> bool {
        self.shared.wanted_by_several(key).is_some_and(|name| {
            let names = family(&name, self.shared.count(&name), |key| new.there.contains_key(key));
            let mut there = names.iter().filter_map(|name| new.there.get(&io::key_of(name)));
            there.any(|&i| i < new.new && new.is_the_same(i, x))
        })
    }
    /// The last good copies of files that cannot be read and share their names with those of other inputs. "a" and "a (2)" are what two of them are called that both want to be "a". If one comes or goes, the
    /// other gets another name. So its last copy may be the one of any of these names.
    fn keep_shared(&self, previous: &[Item], new: &mut Staying) {
        let mut keys: Vec<&String> = heap::gather(self.files.keys().filter(|key| self.shared.files.contains_key(*key)));
        if keys.is_empty() {
            return;
        }
        keys.sort_unstable();
        let mut before: HashMap<String, &Item> = HashMap::new();
        for x in previous.iter().filter(|x| !x.folder) {
            let key = io::key_of(&x.path);
            if self.shared.has(&key) {
                before.make_room();
                before.insert(key, x);
            }
        }
        for key in keys {
            if new.there.contains_key(key) {
                continue; // it lies in a folder that is out of reach as a whole
            }
            let (name, file) = (&self.files[key], &self.shared.files[key]);
            let most = self.shared.count(&io::key_of(&file.wants));
            let names = family(&file.wants, most, |key| before.contains_key(key) || new.there.contains_key(key));
            let mut maybe: Vec<&Item> =
                heap::gather(names.iter().filter_map(|name| before.get(&io::key_of(name)).copied()));
            // what another file has is that file's
            let is_there = |x: &Item| {
                let mut others = names.iter().filter_map(|name| new.there.get(&io::key_of(name)));
                (x.size != 0 && new.starts.contains(&x.start)) || others.any(|&i| new.is_the_same(i, x))
            };
            maybe.retain(|x| !is_there(x));
            if maybe.is_empty() {
                new.without.add(names.iter().map(|name| io::key_of(name)).collect());
            }
            // It is the one of its name if that alone is as the file still is: what is written in one go often has the same date.
            let mut alike = maybe.iter().filter(|x| (x.size, x.modified) == (file.size, file.modified));
            if let (Some(x), None) = (alike.next(), alike.next())
                && io::key_of(&x.path) == *key
            {
                new.add(name, x, key);
                continue;
            }
            // Otherwise nobody can tell, so all of them stay: first those whose names are free.
            let (free, others): (Vec<&Item>, Vec<&Item>) =
                maybe.into_iter().partition(|x| !new.there.contains_key(&io::key_of(&x.path)));
            free.into_iter().for_each(|x| new.add(&x.path, x, key));
            for x in others {
                match new.there.contains_key(key) {
                    true => new.add_beside(&names, x, key, most),
                    false => new.add(name, x, key),
                }
            }
        }
    }
}

struct Work<'a> {
    target: &'a Path,
    options: &'a CreateOptions,
    status: &'a Status,
    stop: &'a StopToken,
    what: What<'a>,
}
impl Work<'_> {
    fn check(&self) -> Res {
        if self.stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) }
    }
    fn complain(&self, skipped: &[Skipped]) -> Res {
        match skipped.first() {
            Some(first) if !self.options.skip_unreadable => Err(first.reason.clone().into()),
            _ => Ok(()),
        }
    }
    /// Of `all` images some could not be read to their end. If the disk refuses a place, that only concerns the drive, so the others still get their new version, as long as there are any. But if there is another reason,
    /// such as a shadow copy that Windows has given up, it says nothing about the drive: then there is no new version, and the next try can be good.
    fn complain_of_images(&self, skipped: &[Skipped], all: usize) -> Res {
        let other = skipped.iter().find(|s| !is_about_refused(&s.reason));
        match other.or(skipped.first().filter(|_| skipped.len() == all)) {
            Some(s) if matches!(self.what, What::Made(_)) => Err(s.reason.clone().into()),
            _ => Ok(()),
        }
    }
    /// The archive, if it is there, and which file that is. From here on nobody else can add a version.
    fn open(&self) -> Res<(Option<Container>, Original)> {
        let target = self.target;
        let only_own = "Furl can only save versions in .furl archives.";
        let file = match File::open_to_change(target, false) {
            Ok(file) => file,
            Err(e) if e.code == Errc::NotFound && !matches!(self.what, What::Changes(_)) => {
                if kind_of_new(target, self.options) != Format::Furl {
                    return Err(refused(only_own, target));
                }
                return Ok((None, Original::default()));
            }
            Err(e) => return Err(e.into()),
        };
        if Ledger::has_nothing_yet(&file).map_err(io::nothing_was_changed)? {
            return Ok((Some(self.begin_there(file)?), Original::default()));
        }
        let c = Container::to_change(file, &self.options.password, self.stop).map_err(|e| match e {
            Fault::Error(e) if e.code == Errc::NotAnArchive => refused(only_own, target),
            e => e,
        })?;
        if c.start != 0 {
            return Err(refused("Self-extracting archives can't store multiple versions.", target));
        }
        if c.file.is_made_up() && c.book.is_none() {
            return Err(refused("This archive has no version history.", target));
        }
        let adds = !matches!(self.what, What::Changes(request) if request.add.is_empty());
        refuse_password(&c, self.options, adds)?;
        let original = Original::of(&c.file);
        Ok((Some(c), original))
    }
    /// An archive that lies elsewhere has its name from the start, and no other file can take its place in the end. So its first version comes about like all others: behind what is there, and that says that there is nothing so far. If nothing comes of it, that
    /// is what stays.
    fn begin_there(&self, file: File) -> Res<Container> {
        if matches!(self.what, What::Changes(_)) {
            return Err(nothing_yet(self.target));
        }
        let there = if self.options.password.is_empty() { begun(&file)? } else { None };
        let (header, cipher) = match there {
            Some(header) => (header, None),
            None => {
                let (header, cipher) = Header::for_new(&self.options.password)?;
                (begin(&file, header, cipher.as_deref())?, cipher)
            }
        };
        let (file, book, versions) = (Arc::new(file), Some(Box::new(Book::new())), Some(&VERSIONS));
        let (index, refused) = (Index::default(), Refused::strict());
        Ok(Container { file, start: 0, header, file_size: FIRST_DATA, cipher, index, book, versions, refused })
    }

    /// `copies`: where the files are read, if not on their drives. `stays`: the archive is changed where it lies. `unread`: hears of everything that people miss, by its name in the archive.
    fn scan(
        &self, inputs: &[Input], copies: Option<&Copies>, pool: &Pool, stays: bool, taken: &HashSet<String>,
        had_content: &dyn Fn(&str) -> bool, stats: &mut Stats, unread: &mut Unread,
    ) -> Res<Vec<Found>> {
        let target = self.target;
        let Scanned { mut found, missed, outside, elsewhere, declined, refused, .. } = match self.what {
            What::Made(look) => {
                let _span = trace::span("(scan)");
                let found = look()?;
                found.iter().for_each(|f| self.status.found(f));
                Scanned { found, ..Default::default() }
            }
            _ => look_around(inputs, self.options, copies, pool, self.status, self.stop)?,
        };
        (stats.links_outside, unread.declined) = (outside, declined);
        refused.iter().for_each(|name| unread.refused.add(name));
        let skipped = &mut stats.skipped;
        for (name, path) in elsewhere {
            unread.elsewhere.make_room();
            unread.elsewhere.insert(io::key_of(&name), path);
        }
        for (s, name) in missed {
            // What is there now but does not go into archives, like a link to a drive, is no gap. Nor is what Linux makes up, unless there has been
            // something real in its place: before 1.5.7 such files went into archives, always empty.
            if s.reason.code != Errc::Unsupported || (s.reason.detail == io::MADE_UP && had_content(&name)) {
                unread.missed(&name, &s.path);
            }
            skipped.add(s);
        }
        leave_out_names(&mut found, skipped);
        leave_out_itself(&mut found, target, stays);
        if inputs.len() > 1 && !unread.places.is_empty() {
            leave_out_closed(&mut found, &unread.places);
        }
        let renamed = make_unique(&mut found, taken);
        unread.shared = Shared::of(inputs);
        unread.shared.add(&found, &renamed);
        unread.families = unread.places.iter().filter_map(|(name, _)| unread.shared.family_of_missing(name)).collect();
        Ok(found)
    }

    /// What older versions have that looks like one of these files, by size, date and a name that it can have had, but for what the last one has as well. `latest`: the files of that one, `names`: where to find them there. A version
    /// that cannot be read is no reason not to add another one.
    fn beside(
        &self, c: &Container, latest: &[Item], names: &HashMap<String, usize>, files: &[(String, Found)], pool: &Pool,
    ) -> Res<Vec<Item>> {
        let _span = trace::span("(older lists)");
        let last = c.book.as_ref().unwrap().versions.len() - 1;
        let first = last.saturating_sub(LOOKS_BACK);
        if first == last {
            return Ok(Vec::new());
        }
        // names that the last version does not have, and how these files look
        let mut more: HashMap<String, HashSet<(u64, u64)>> = HashMap::new();
        for (key, f) in files.iter().filter(|(_, f)| f.size != 0) {
            let itself = (!names.contains_key(key)).then(|| key.clone());
            for name in itself.into_iter().chain(shorter_names(key)) {
                more.make_room();
                let looks = more.entry(name).or_default();
                looks.make_room();
                looks.insert((f.size, f.modified));
            }
        }
        let is_there = |x: &Item| {
            let i = latest.partition_point(|y| y.folder || y.size == 0 || y.start < x.start);
            latest.get(i).is_some_and(|y| (y.start, y.modified) == (x.start, x.modified) && y.path == x.path)
        };
        // A folder that has another name now has left thousands of files behind that nobody asks for.
        let is_like = |x: &Item| {
            let (key, looks) = (io::key_of(&x.path), (x.size, x.modified));
            let is_one = |name: &str| {
                names.get(name).is_some_and(|&i| (latest[i].size, latest[i].modified) == looks)
                    || more.get(name).is_some_and(|more| more.contains(&looks))
            };
            is_one(&key) || shorter_names(&key).any(|name| is_one(&name))
        };
        // Some of them are complete lists, and those of a whole drive take a lot of memory. So there is never more than one of these at a time.
        let (next, all, large) = (AtomicUsize::new(first), Mutex::new(Vec::new()), Mutex::new(()));
        pool.each((last - first).min(4), Priority::Normal, |_| {
            while let k = next.fetch_add(1, Ordering::Relaxed)
                && k < last
            {
                self.check()?;
                let _alone = (c.book.as_ref().unwrap().versions[k].items.plain > LARGE_LIST).then(|| lock(&large));
                let list = match c.new_in(k) {
                    Err(Fault::Damaged) => continue,
                    list => list?,
                };
                let files = list.into_iter().filter(|x| !x.folder && x.size != 0);
                let alike = heap::gather(files.filter(|x| !is_there(x) && is_like(x)));
                lock(&all).add_each(alike);
            }
            Ok(())
        })?;
        Ok(all.into_inner().unwrap_or_else(|e| e.into_inner()))
    }
    /// Folders that are not those of this version, although they are called the same: they were renamed, or somebody has given others. Whatever comes or goes gives a folder the date of that moment, so its date can only be a
    /// newer one than that of the version, or the one that it had. Of several inputs with the same name, that is the first one: if it has another date, others have been given, or in another order.
    /// `dates`: those that the folders of the version have now and had then.
    fn other_folders(dates: &HashMap<String, (u64, u64)>, created: u64) -> HashSet<String> {
        let mut others: HashSet<String> = HashSet::new();
        for (key, _) in dates.iter().filter(|(_, (now, then))| now != then && *now < created) {
            others.make_room();
            others.insert(key.clone());
        }
        others
    }
    /// Finds out which files are as some version has them. Those with the same size and date are, unless they have changed while that
    /// version was being made: then the date does not tell. Nor does it if the file has come to its place since, or if it may be another one than that of the version, see `Shared`, `Twins` and `other_folders`.
    /// `is_away`: something is out of reach whose name others have as well. `proven`: see `Edition`, for the new version.
    #[expect(clippy::too_many_arguments)]
    fn sort_out(
        &self, found: Vec<Found>, c: Option<&Container>, older: &mut Older, shared: &Shared, is_away: bool,
        proven: bool, pool: &Pool,
    ) -> Res<Sorted> {
        let _span = trace::span("(sort out)");
        let mut out = Sorted::default();
        let mut open: Vec<(String, Found)> = Vec::new();
        let mut folders: HashMap<String, u64> = HashMap::new();
        for f in found {
            let key = io::key_of(&f.name);
            if f.folder {
                let Found { name: path, modified, attributes, .. } = f;
                folders.make_room();
                folders.insert(key, modified);
                out.items.add(Item { path, folder: true, modified, attributes, ..Default::default() });
            } else {
                open.add((key, f));
            }
        }
        let versions = c.and_then(|c| c.book.as_ref()).map_or(0, |b| b.versions.len());
        let last = versions.checked_sub(1);
        let mut most = 0;
        // An archive can have versions of different folders. But a file that the last few do not have is most likely a new one.
        let mut in_vain = 0;
        let unsure = c.map_or_else(Ranges::default, |c| made_of_unsure(&c.index.groups));
        let mut twins = Twins::default();
        let mut each: Option<HashMap<u64, u64>> = None;
        // files of the last version that nobody had looked at for it, by their names, and where they lie in the stream: the version before it takes its place for them
        let mut unseen: HashMap<String, u64> = HashMap::new();
        // the folders of the last version
        let mut last_folders: HashSet<String> = HashSet::new();
        let mut k = last;
        while let (Some(number), Some(c)) = (k, c) {
            if Some(number) != last && open.is_empty() {
                break;
            }
            self.check()?;
            let list = match c.items_of(number) {
                // an old version that nobody can read any more is no reason not to add a new one: what is still open is read then
                Err(fault) if fault.is_damage() && Some(number) != last => break,
                list => list?,
            };
            let editions = &c.book.as_ref().unwrap().versions[..=number];
            let edition = &editions[number];
            // the last time that somebody has looked at the disk, or when each file was read
            let looker = editions.iter().rposition(has_looked);
            // whoever only adds or removes files does not say what was out of reach by then
            let lacks = editions[looker.unwrap_or(number)..].iter().any(|x| x.about.left_out != 0);
            let looked = looker.map(|k| editions[k].about.created);
            if looked.is_none() && each.is_none() {
                each = Some(when_read(c)?);
            }
            let created = looked.unwrap_or(edition.about.created);
            // if nobody can tell, it is enough that nothing about a file has changed since it got its date
            let is_untouched = |f: &Found| f.since != 0 && f.since <= f.modified.saturating_add(TWO_SECONDS);
            let seen = |f: &Found, x: &Item| match (looked, &each) {
                (None, Some(each)) if x.size != 0 => match each.get(&x.start) {
                    Some(&when) if when != 0 => when,
                    _ if is_untouched(f) => created,
                    _ => 0,
                },
                _ => created,
            };
            let in_doubt = proven && !edition.proven;
            let compares = editions[looker.unwrap_or(0)..].iter().all(|x| x.by >= COMPARES_CONTENTS);
            let mut by_path: HashMap<String, usize> = HashMap::new();
            for (i, x) in list.iter().enumerate().filter(|(_, x)| !x.folder) {
                by_path.make_room();
                by_path.insert(io::key_of(&x.path), i);
                older.knows(x);
            }
            let same = |files| same::find(c, &c.index.groups, files, pool, self.stop);
            let looks = shared.looks(&list, &by_path, same)?;
            let (is_last, mut away) = (Some(number) == last, not_seen(&list));
            if let Some(k) = looker.filter(|k| editions[k + 1..].iter().any(|x| x.by < SAYS_WHO_LOOKED)) {
                // an older Furl has made a version since then, and does not say which of these it has only taken over
                let before = match c.items_of(k) {
                    Err(fault) if fault.is_damage() => break,
                    before => before?,
                };
                before.iter().filter(|x| x.attributes & NOT_SEEN != 0).for_each(|x| away.add(&x.path));
            }
            for x in list.iter().filter(|x| x.folder && is_last) {
                last_folders.make_room();
                last_folders.insert(io::key_of(&x.path));
            }
            if is_last && !self.options.read_all {
                twins = Twins::new(&list, &by_path, &self.beside(c, &list, &by_path, &open, pool)?, same)?;
            }
            // the dates of the folders, those of now and those that they had
            let mut dates: HashMap<String, (u64, u64)> = HashMap::new();
            for x in list.iter().filter(|x| x.folder && x.modified != 0) {
                let key = io::key_of(&x.path);
                if let Some(&now) = folders.get(&key).filter(|now| **now != 0 && !away.has(&key)) {
                    dates.make_room();
                    dates.insert(key, (now, x.modified));
                }
            }
            // What lies in another folder is another one as well, even if it was made in the same moment, or somebody has given all of them the same date. It can look like what the version has, file by file. So all of it is read, however long
            // that takes, but only once: the next version knows this folder.
            let mut others = Work::other_folders(&dates, created);
            // The same for each file, if both versions know which one it is. This finds folders that have been exchanged whatever their dates say.
            let exchanged = Exchanged::find(&open, |key, f| {
                let x = &list[*by_path.get(key)?];
                is_same_file(x.attributes, f.which).filter(|_| x.size != 0 && f.since < seen(f, x))
            });
            let is_in_one = |others: &HashSet<String>, key: &str| {
                !others.is_empty() && ways_to(folder_of(key)).any(|x| others.contains(x))
            };
            if !others.is_empty() && (is_away || lacks) {
                // One of several inputs is just away for some time, or has been. Then a folder of theirs has the date of another one, and that alone is no reason to read all of the others.
                let looks_like = |f: &Found, x: &Item| (x.size, x.modified) == (f.size, f.modified);
                let as_before = |(key, f): &&(String, Found)| {
                    is_in_one(&others, key) && by_path.get(key).is_some_and(|&i| looks_like(f, &list[i]))
                };
                let of_these = open.iter().filter(as_before);
                let (count, bytes) = of_these.fold((0, 0u64), |(n, all), (_, f)| (n + 1, all.saturating_add(f.size)));
                if count >= FEW_FILES || bytes >= FEW_BYTES {
                    others.retain(|key| !shared.has(key));
                }
            }
            let may_be_another = |key: &str, x: &Item, is_latest: bool| {
                if x.size == 0 || is_latest && others.is_empty() && twins.all.is_empty() {
                    return false;
                }
                let (folder, is_in_another) = (folder_of(key), is_in_one(&others, key));
                // Two folders can have been made in the same moment, but hardly all that they lie in as well. Of several that are called the same only one has its date in the archive.
                let is_same = || {
                    dates.get(folder).is_some_and(|(now, then)| now == then) && !is_in_another && !shared.has(folder)
                };
                // The last version has a folder of this name and not this file. So there have been several folders of that name in turn, and who knows whether this is the one of long ago.
                let in_turn = !is_latest && last_folders.contains(folder);
                is_in_another || twins.has(key, x, is_same()) || in_turn && !is_same()
            };
            let (mut rest, mut noted, mut hits) = (Vec::new(), Vec::new(), 0);
            for (key, mut f) in open {
                let Some(&i) = by_path.get(&key) else {
                    rest.add((key, f));
                    continue;
                };
                let x = &list[i];
                if away.has(&key) && !self.options.read_all {
                    // this version only has it from the one before, so that has to tell
                    if is_last && x.size != 0 {
                        f.older = Some((x.start, x.size));
                        unseen.make_room();
                        unseen.insert(key.clone(), x.start);
                        if self.options.skip_unreadable {
                            older.reserve(x.start);
                        }
                    }
                    // if it looks different now, or has changed since then, none of those before can say that it is the same
                    if (x.size, x.modified) == (f.size, f.modified) && f.since < edition.about.created {
                        noted.add((key, f));
                    } else {
                        hits += 1;
                        out.changed.add(f);
                    }
                    continue;
                }
                let is_latest = is_last || unseen.get(&key) == Some(&x.start);
                // These contents may have got another name since. Then the file of that name can have their place in the new version, or it needs it if it cannot be read, and no two files lie at the
                // same place. So this one is read, and has copies of what is there (`Older::compare`).
                if x.size != 0 && !is_latest && (older.reserved(x.start) || older.taken(x.start)) {
                    rest.add((key, f));
                    continue;
                }
                hits += 1;
                let looks_as_before = (x.size, x.modified) == (f.size, f.modified);
                let is_certain = !f.unsure
                    && is_same_file(x.attributes, f.which) != Some(false)
                    && !exchanged.has(&key)
                    && x.modified.saturating_add(TWO_SECONDS) < seen(&f, x)
                    && f.since < seen(&f, x)
                    && shared.is_certain(&key, x, &looks, lacks, in_doubt)
                    && !may_be_another(&key, x, is_latest)
                    && (compares || !unsure.touches(x.start, x.size));
                if looks_as_before && is_certain && !self.options.read_all {
                    self.status.bytes_done.fetch_add(x.size, Ordering::Relaxed);
                    self.status.files_done.fetch_add(1, Ordering::Relaxed);
                    older.takes(x);
                    out.items.add(Item { path: f.name, attributes: f.attributes, ..x.clone() });
                    continue;
                }
                f.older = (x.size != 0).then_some((x.start, x.size));
                if let Some(made) = &f.made {
                    made.comes_after(x.size, x.checksum);
                }
                if is_latest && x.size != 0 && self.options.skip_unreadable {
                    older.reserve(x.start);
                }
                out.changed.add(f);
            }
            in_vain = if hits == 0 { in_vain + 1 } else { 0 };
            if hits + noted.len() > most || is_last {
                (most, out.base) = (hits + noted.len(), Some((number, list)));
            }
            if in_vain == 2 {
                out.changed.add_each(core::mem::take(&mut rest).into_iter().map(|(_, f)| f));
            }
            k = number.checked_sub(1);
            if rest.is_empty() && !noted.is_empty() {
                // Only what has a note is still open. A file that is always in use has it in every version but the first, and that takes a while with hundreds of them. So on to the one in which it was written, and to the one before that.
                let is_written_in = |at: usize| {
                    let new = c.new_in(at).map(|new| not_seen(&new));
                    new.is_ok_and(|new| noted.iter().any(|(key, _)| new.has(key)))
                };
                let mut at = number;
                while let back @ 1.. = editions[at].back
                    && !is_written_in(at)
                {
                    at -= back as usize; // it was there already in the version that the list of this one builds upon
                }
                (k, in_vain) = (at.checked_sub(1), 0);
            }
            open = rest;
            open.add_each(noted);
        }
        out.changed.add_each(open.into_iter().map(|(_, f)| f));
        Ok(out)
    }

    fn run(&self, inputs: &[Input]) -> Res<Stats> {
        let Self { target, options, status, stop, .. } = *self;
        for input in inputs {
            let name = input.archive_path.replace('\\', "/");
            let name = name.trim_end_matches('/');
            if !name.is_empty() && !super::index::path_is_plain(name) {
                return Err(refused("This name cannot be used in an archive.", &input.source));
            }
        }
        let pool = Pool::new(thread_count(options.threads))?;
        let (mut there, original) = self.open()?;
        let began = io::now();
        // What changes from here on is newer than this version. So the copies are made after that, or the next version would take something for unchanged that has changed in between.
        let wants_copies = options.shadow_copy && !matches!(self.what, What::Made(_));
        let moment = if wants_copies { Some(Moment::of(inputs)?) } else { None };
        let mut stats = Stats::default();
        // what stays because nobody has asked for anything else
        let mut staying: Vec<Item> = Vec::new();
        let mut taken = HashSet::new();
        if let (What::Changes(_), Some(c)) = (self.what, &there) {
            for x in &c.index.items {
                taken.make_room();
                taken.insert(io::key_of(&x.path));
            }
        }
        let mut unread = Unread::default();
        // An ordinary archive makes room for a new file, and its other names lead to the old one from then on.
        let stays = there.as_ref().is_some_and(|c| c.book.is_some());
        // whether some version has a file with something in it there
        let had_content = |name: &str| {
            let mut place = Family::default();
            place.add(name);
            let has = |all: &[Item]| all.iter().any(|x| x.size != 0 && place.has(&io::key_of(&x.path)));
            let Some(c) = &there else { return false };
            let versions = c.book.as_ref().map_or(0, |book| book.versions.len());
            has(&c.index.items) || (0..versions).any(|k| c.items_of(k).map_or(true, |all| has(&all)))
        };
        let copies = moment.as_ref().map(|m| &m.copies);
        let mut found = self.scan(inputs, copies, &pool, stays, &taken, &had_content, &mut stats, &mut unread)?;
        stats.without_copy = moment.as_ref().map_or_else(Vec::new, Moment::without);
        self.complain(&stats.skipped)?;
        if let (What::Changes(request), Some(c)) = (self.what, &there) {
            let going = Going::new(request, &found, &c.index.items, &HashSet::new());
            staying.add_each(c.index.items.iter().filter(|x| !going.takes(x.folder, &x.path, &x.path)).cloned());
        }
        let previous = there.as_ref().map_or(&[][..], |c| &c.index.items);
        if matches!(self.what, What::Changes(_)) {
            unread = Unread::default(); // everything that nobody has found stays anyway
        } else if !unread.places.is_empty() {
            unread.look_elsewhere(previous, &options.exclude, |_| false); // nothing has a place so far
            let mut missing: Vec<PathBuf> = Vec::new();
            for (input, name) in inputs.iter().map(|x| (x, io::name_of(x))) {
                let is_missing = if name.is_empty() { unread.drive } else { unread.folders.has(&io::key_of(&name)) };
                if is_missing {
                    missing.add(io::source_of(input));
                }
                if !name.is_empty() {
                    unread.named.add(&name);
                }
            }
            // of several with the same name the one that is really missing
            let itself = missing.iter().position(|input| unread.places.iter().any(|(_, path)| path == input));
            stats.stale = missing.into_iter().nth(itself.unwrap_or(0)).or(stats.stale.take());
        }
        status.phase(Phase::Compressing);
        self.check()?;
        let look = status.seconds();

        // an ordinary archive becomes the first version of one that keeps them
        let book = there.as_ref().and_then(|c| c.book.as_ref());
        if book.is_some_and(|b| b.lost.is_some()) {
            let why = "Furl couldn't read the last changes to this archive. The new version replaces those changes. Earlier versions are unchanged.";
            stats.skipped.push(Skipped { path: target.into(), reason: Error::new(Errc::Unsupported, why, target) });
            stats.stale = Some(target.into());
        }
        let end = book.map(|b| [b.ledger.end, b.ledger.stream, b.ledger.held]);
        let _undo = there.as_ref().zip(book).map(|(c, book)| Undo::new(&c.file, book));
        let mut older = Older::new(there.as_ref());
        // Nobody else gets the place in the stream of what stays, and be it for the same contents.
        staying.iter().for_each(|x| older.takes(x));
        if unread.drive || !unread.folders.is_empty() {
            previous.iter().filter(|x| unread.below(&io::key_of(&x.path))).for_each(|x| older.takes(x));
        }
        // What the version before has under a name where nobody looks this time may turn out to be out of reach only when it is read. If a copy had its place by then it could not stay, and as soon as
        // that copy is deleted nothing would be left of it.
        if options.skip_unreadable && !unread.elsewhere.is_empty() {
            let links = unread.other_ways();
            previous
                .iter()
                .filter(|x| x.size != 0 && links.has(&io::key_of(&x.path)))
                .for_each(|x| older.reserve(x.start));
        }
        if options.skip_unreadable && unread.shared.any {
            let of_several = |x: &&Item| x.size != 0 && unread.shared.has(&io::key_of(&x.path));
            previous.iter().filter(of_several).for_each(|x| older.reserve(x.start));
        }
        if io::LISTINGS_LAG && !matches!(self.what, What::Made(_)) {
            // if there is nothing yet that they can be compared with, all of them are read anyway
            let is_first = book.is_none_or(|b| b.versions.is_empty());
            look_again(&mut found, is_first || options.read_all, &pool, status, stop)?;
            unread.shared.look_again(&found);
        }
        // Some systems always answer with the time of now, and that says nothing.
        found.iter_mut().filter(|f| f.since >= began).for_each(|f| f.since = 0);
        // the next version wants to know which files these were
        let with_contents = found.iter_mut().filter(|f| !f.folder && f.size != 0);
        with_contents.for_each(|f| f.attributes = with_mark(f.attributes, f.which));
        // In a version of Furl up to 1.5.6 a file can have the contents of another one that had the same name in another input, and the same size and date. Nothing in there tells. So all files with such names are read
        // once, but not every time because a drive is away: the new version vouches for all of them as soon as nothing of that is out of reach, and what comes from such a version is as good. If just a single file cannot be
        // read, it does as well: that may be one that is always open.
        let latest = book.and_then(|b| b.versions.last());
        let proven = latest.is_none_or(|v| v.proven) || unread.shared.any && !unread.has_shared();
        let is_away = unread.has_shared();
        let images = found.len();
        let mut sorted = self.sort_out(found, there.as_ref(), &mut older, &unread.shared, is_away, proven, &pool)?;
        let changed = core::mem::take(&mut sorted.changed);
        let (mut w, kept) = match (&there, end) {
            (Some(c), Some(end)) => {
                (Writer::go_on(target, options, status, &pool, stop, Some((c, end)), None, &older)?, 0)
            }
            (old, _) => {
                let header = old.as_ref().map(|c| &c.header);
                let mut w = Writer::go_on(target, options, status, &pool, stop, None, header, &older)?;
                let groups = old.as_ref().map_or(&[][..], |c| &c.index.groups);
                for g in groups {
                    w.keep(old.as_ref().unwrap(), g)?;
                }
                (w, groups.len())
            }
        };
        let known = stats.skipped.len();
        w.add(changed, |s, name| {
            if s.reason.code != Errc::NotFound || !is_deleted(&s.path) {
                unread.unreadable(name, &s.path);
            }
            stats.skipped.add(s);
        })?;
        self.complain(&stats.skipped[known..])?;
        self.complain_of_images(&stats.skipped[known..], images)?;
        drop(moment); // everything has been read
        // whoever has all of the new version tested needs no older one in its stead, and hears if anything in there is damaged
        if older.is_damaged() && !options.prove {
            // a damaged place can turn up by chance as well, when there was no time to look at the others
            let why = match older.is_unchecked() {
                false => {
                    "Part of this archive is damaged. Furl saved the contents it needed from there again, from your files. Unchanged files and earlier versions may still be damaged, so test the archive."
                }
                true => {
                    "Part of this archive is damaged, and Furl couldn't check everything that the new version uses from it. Test the archive to see which files are damaged, in the new version as well."
                }
            };
            stats.skipped.push(Skipped { path: target.into(), reason: Error::new(Errc::Unsupported, why, target) });
            stats.stale.get_or_insert_with(|| target.into());
        }
        let checked = older.checked();
        let (read, write) = (status.read_time.seconds(), status.write_time.seconds());
        stats.times = Times { look, read, write, ..older.times() };
        let packed = status.seconds();
        let written = w.stop_here();
        if known != stats.skipped.len()
            && !matches!(self.what, What::Changes(_))
            && let Some(path) = unread.look_elsewhere(previous, &options.exclude, |x| older.taken(x.start))
            && stats.stale.is_none()
        {
            stats.stale = Some(path);
        }
        let prints = if written.prints.iter().all(Vec::is_empty) { None } else { older.into_prints() };

        let mut items = core::mem::take(&mut sorted.items);
        // whether there is something in this version that nobody has looked for on the disk
        let is_unseen = staying.iter().any(|x| !x.folder);
        let from = items.len();
        items.add_each(staying);
        let stay = from..items.len();
        items.add_each(written.items.iter().cloned());
        if matches!(self.what, What::Changes(_)) {
            // a folder that spoke for all in it can have come anew, or have gone
            let unseen = not_seen(previous);
            if !unseen.is_empty() {
                let mut there = HashMap::new();
                for (i, x) in items.iter().enumerate() {
                    there.make_room();
                    there.insert(io::key_of(&x.path), i);
                }
                note_not_seen(&mut items, &there, |key, i| stay.contains(&i) && unseen.has(key), |_| false);
            }
        }
        let in_older = |look: &mut dyn FnMut(&[Item]) -> bool| {
            let Some((c, book)) = there.as_ref().and_then(|c| Some((c, c.book.as_ref()?))) else { return false };
            // what cannot be read may have it
            (0..book.versions.len()).rev().any(|k| c.items_of(k).is_ok_and(|list| look(&list)))
        };
        let mut same = Same::default();
        if let Some(c) = there.as_ref().filter(|_| unread.shared.any && !unread.places.is_empty()) {
            // what is new lies in the same file behind the rest, unless an ordinary archive begins to keep versions: then nobody finds it, and it counts as different
            let groups = c.index.groups.iter().chain(&written.groups[kept..]).map(Group::copy);
            let of_several = |x: &&Item| !x.folder && unread.shared.has(&io::key_of(&x.path));
            let files = previous.iter().chain(&items).filter(of_several).map(Content::of);
            same = same::find(c, &heap::gather(groups), heap::gather(files), &pool, stop)?;
        }
        let new = items.len();
        if let Some(key) = unread.keep_unread(previous, &mut items, &options.exclude, &same, &in_older)
            && stats.stale.is_none()
        {
            stats.stale = unread.reason_of(&key).map(|(_, path)| path.clone());
        }
        stats.kept = unread.places_of(&items[new..]);
        let read = written.items.iter().map(|x| x.size).sum();
        items.iter_mut().for_each(settle);
        put_in_order(&mut items);
        let files = items.iter().filter(|x| !x.folder).count() as u32;
        let about = Version {
            // see `has_looked`
            created: if is_unseen { began | 1 } else { began + began % 2 },
            comment: match self.what {
                What::Changes(request) => request.comment.clone().unwrap_or_default(),
                What::Exactly | What::Made(_) => options.comment.clone(),
            },
            files,
            folders: items.len() as u32 - files,
            bytes: items.iter().map(|x| x.size).sum(),
            read,
            left_out: stats.skipped.len() as u32,
            ..Default::default()
        };
        status.phase(Phase::Finishing);
        let base = sorted.base.as_ref().map(|(k, list)| (*k, &list[..]));
        let edition = Edition { about, level: options.level, by: VERSION_NUMBER, proven, ..Default::default() };
        let prove = options.prove.then_some(status);
        let finished =
            finish(&mut there, original, written, kept, edition, &items, base, prints, checked, &pool, stop, prove)?;
        let v = finished.version;
        (stats.files, stats.folders, stats.bytes_in) = (v.files, v.folders, v.bytes);
        (stats.archive, stats.bytes_packed) = (finished.archive, finished.size);
        status.bytes_packed.store(finished.size, Ordering::Relaxed);
        (stats.version, stats.seconds) = (Some(v), status.seconds());
        stats.times.finish = stats.seconds - packed;
        pool.trim_memory();
        Ok(stats)
    }
}

struct Finished {
    version: Version,
    archive: PathBuf,
    size: u64,
}
/// Writes down what there is now, and lets it count. `there`: the archive so far; it is closed if another file takes its place, which only happens if it is still the `original`. `kept`: how
/// many of the groups come from there in that case. `prove`: everything in the new version is read back before it counts, also what older ones have stored, and that is shown there. Otherwise `--keep` could delete the
/// last version that still works. `checked`: how much was read already to find out whether what comes from older versions is in order.
#[expect(clippy::too_many_arguments)]
fn finish(
    there: &mut Option<Container>, original: Original, mut written: Written, kept: usize, mut edition: Edition,
    items: &[Item], base: Option<(usize, &[Item])>, prints: Option<Prints>, checked: u64, pool: &Pool,
    stop: &StopToken, prove: Option<&Status>,
) -> Res<Finished> {
    let _span = trace::span("(finish version)");
    let mut groups: Vec<Group> = Vec::new();
    let mut book = Book::new();
    let (mut first, mut is_next) = (None, false);
    if let Some(c) = there {
        if let Some(b) = c.book.take() {
            is_next = b.lost.is_none();
            book = *b;
            groups = core::mem::take(&mut c.index.groups);
        } else {
            first =
                Some((core::mem::take(&mut c.index.items), c.index.created, c.index.level, c.index.comment.clone()));
        }
    }
    let end = if groups.is_empty() && kept != 0 { FIRST_DATA } else { book.ledger.end };
    let cipher = written.cipher.clone();
    let out = &written.out;
    let mut scribe = Scribe {
        write: &|at, data| out.put_early(at, data),
        cipher: cipher.as_deref(),
        pool,
        at: written.position,
        serial: book.ledger.next_serial,
    };
    if let Some((mut items, created, level, comment)) = first {
        groups.add_each(written.groups.drain(..kept));
        items.iter_mut().for_each(settle);
        put_in_order(&mut items);
        let files = items.iter().filter(|x| !x.folder).count() as u32;
        let bytes = items.iter().map(|x| x.size).sum();
        let added = groups.iter().map(|g| g.size).sum();
        let folders = items.len() as u32 - files;
        let number = 1;
        let about = Version { number, created, comment, files, folders, bytes, read: bytes, added, left_out: 0 };
        // all of it has been read when that was packed
        let first = Edition { about, level, by: VERSION_NUMBER, proven: true, ..Default::default() };
        book.add(first, &items, None, &groups, &mut scribe)?;
        book.ledger.next_version = 2;
    }
    groups.add_each(core::mem::take(&mut written.groups));
    if let Some(prints) = prints {
        let [own, scattered] = core::mem::take(&mut written.prints);
        let Ledger { prints: own_sheets, scattered: scattered_sheets, .. } = &mut book.ledger;
        for (there, sheets, most, new) in [
            (prints.own, own_sheets, MOST_SHEETS, own),
            (prints.scattered, scattered_sheets, MOST_SCATTERED, scattered),
        ] {
            there.drop_lost(sheets);
            let Shelf { mut all, mut counts, .. } = there;
            all.add_each(new);
            scribe.shelve(sheets, most, &mut counts, all.len(), |from| write_prints(&all[from..]))?;
        }
    }
    edition.about.number = book.ledger.next_version as u32;
    book.ledger.next_version += 1;
    let mut about = edition.about.clone();
    book.add(edition, items, base, &groups, &mut scribe)?;
    about.added = scribe.at - end;
    book.versions.last_mut().unwrap().about.added = about.added;
    (book.ledger.stream, book.ledger.held) = (written.stream, written.held);
    book.close(&mut scribe)?;
    let ledger = &book.ledger;
    if stop.stopped() {
        return Err(Fault::Cancelled);
    }
    // The first version of an archive is made like any other archive. From then on what is new may consist of what is old.
    let size_of = |files: &[Item]| files.iter().map(|x| x.size).sum::<u64>();
    let most = READ_AT_MOST.load(Ordering::Relaxed);
    // If there is more, as many files as there is time for.
    let mut left = if size_of(&written.items) <= most { most } else { most.saturating_sub(checked) };
    let mut some: Vec<Item> = Vec::new();
    if there.is_some() && prove.is_none() {
        for x in &written.items {
            if let Some(rest) = left.checked_sub(x.size) {
                left = rest;
                some.add(x.clone());
            }
        }
    }
    let files = match prove {
        Some(status) => {
            status.again(Phase::Testing);
            status.bytes_total.store(size_of(items), Ordering::Relaxed);
            items
        }
        None => &some[..],
    };
    let fresh = Fresh { from: end, files, pool, stop, status: prove, is_next };
    let archive = match written.out.settle()? {
        Place::Same(file) => {
            turn_page(&file, ledger, &cipher, fresh)?;
            // what an interrupted run has left behind
            if file.size()? > ledger.end {
                let _ = file.set_size(ledger.end);
            }
            file.path().to_path_buf()
        }
        Place::New(new) => {
            let file = new.file();
            begin(file, written.header, cipher.as_deref())?;
            file.set_size(ledger.end)?;
            #[cfg(test)]
            super::tests::perhaps_spoil(file, stop);
            turn_page(file, ledger, &cipher, fresh)?;
            // the old content comes from where it came from
            let mark = if there.is_some() { io::web_mark(new.target()) } else { Vec::new() };
            *there = None; // from here on only `original` has it open
            new.put_in_place(&mark, There::IsStill(original))?
        }
    };
    Ok(Finished { version: about, archive, size: ledger.end })
}

fn work_on(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
    what: What,
) -> Result<Stats> {
    let status = Status::new(Phase::Scanning, stop);
    let work = Work { target: archive, options, status: &status, stop, what };
    let done = reporting(&status, progress, || attempt(|| work.run(inputs)));
    done.map_err(|e| as_heard(e.into_error(archive), archive))
}
/// Adds a version with these files to an archive that keeps versions, or makes a new one. Files whose size and date are as in an earlier
/// version are not read again, unless `CreateOptions::read_all` says so. An archive of Furl's own kind that does not keep versions
/// so far does from then on, and what it has is the first one.
pub fn snapshot(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    if inputs.is_empty() {
        return Err(Error::new(Errc::InvalidArgument, "There is nothing to add.", ""));
    }
    work_on(archive, inputs, options, progress, stop, What::Exactly)
}
/// The same with files that are not on any disk: `look` tells what there is.
pub fn keep(
    archive: &Path, look: &(dyn Fn() -> Res<Vec<Found>> + Sync), options: &CreateOptions,
    progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    work_on(archive, &[], options, progress, stop, What::Made(look))
}
/// What `update()` does to an archive that keeps versions: the changes make another one.
pub fn change(
    archive: &Path, request: &UpdateRequest, options: &CreateOptions, progress: Option<ProgressFn<'_>>,
    stop: &StopToken,
) -> Result<Stats> {
    work_on(archive, &request.add, options, progress, stop, What::Changes(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `+` stands before a file that is the same, `-` before one that is not, and `?` where nobody knows. Which of them are read because of the folders that they lie in?
    fn read(files: &[&str]) -> Vec<String> {
        let signs: HashMap<&str, u8> = files.iter().map(|x| (&x[1..], x.as_bytes()[0])).collect();
        let files: Vec<_> = files.iter().map(|x| (x[1..].to_string(), Found::default())).collect();
        let exchanged = Exchanged::find(&files, |key, _| Some(signs[key] == b'+').filter(|_| signs[key] != b'?'));
        files.into_iter().map(|x| x.0).filter(|key| exchanged.has(key)).collect()
    }

    #[test]
    fn exchanged_folders() {
        assert!(read(&["+a/1", "+a/2", "?a/3", "+b/x/1"]).is_empty(), "nothing is another one");
        assert_eq!(read(&["-a/1", "+a/2", "?a/3", "+b/1"]), ["a/1", "a/2", "a/3"], "half of them");
        assert!(read(&["-a/1", "+a/2", "+a/3"]).is_empty(), "one of three: only that one is read, by itself");
        assert_eq!(read(&["-1", "+2"]), ["1", "2"], "files that somebody has given");
        assert!(read(&[]).is_empty() && read(&["?a/1"]).is_empty());
        // Thousands of folders with one file each have been exchanged with the one that they lie in, and some of these files look like those before.
        let mut files: Vec<String> =
            (0..3000).map(|i| format!("{}all/{i}/file", if i % 500 == 7 { "+" } else { "-" })).collect();
        files.extend((0..50).map(|i| format!("+all/much/{i}")));
        files.push("+other/file".into());
        let found = read(&files.iter().map(String::as_str).collect::<Vec<_>>());
        assert_eq!(
            found.len(),
            3000,
            "all of these, but not the folder that is certainly the same, nor another one that was given"
        );
        // folders in between that have no files of their own, and none that anybody knows
        assert_eq!(
            read(&["-a/b/c/1", "+a/b/d/1", "?a/b/e/f/1", "+a/2", "+a/3", "+a/4"]),
            ["a/b/c/1", "a/b/d/1", "a/b/e/f/1"]
        );
        // One of many was exchanged. A small one beside it has nothing to do with that.
        let files = ["-a/one/1", "-a/one/2", "+a/two/1", "+a/three/1", "+a/four/1", "+a/five/1"];
        assert_eq!(read(&files), ["a/one/1", "a/one/2"]);
        // The other way round: nearly all of them were, and the one that was not is read as well, because that can't be told from an accident.
        let files = ["+a/one/1", "-a/two/1", "-a/three/1", "-a/four/1"];
        assert_eq!(read(&files).len(), 4);
    }
}
