//! Another version for an archive that keeps them: which files have changed, what is new about them, and in which order all of it goes to
//! the disk so that nothing can be lost. `ledger.rs` has what such an archive looks like.
use core::sync::atomic::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::container::{Container, HEADER_SIZE, Header};
use super::contents::thread_count;
use super::create::{Going, kind_of_new, leave_out_names, make_unique};
use super::index::{Group, Item};
use super::io::{self, File, Found};
use super::ledger::{
    Book, Edition, FIRST_DATA, Fresh, Scribe, Undo, VERSIONS, new_header, put_in_order, settle, turn_page,
};
use super::older::{Older, Prints, write_prints};
use super::progress::{Status, reporting};
use super::writer::{Place, Writer, Written};
use crate::base::heap::{Roomy, RoomyTable};
use crate::base::pool::{Pool, attempt};
use crate::base::{Fault, Res, trace};
use crate::*;

/// So many bytes of new files, and no more, are read back before a version counts. For whole drives that would take too long.
const READ_BACK: u64 = 2 << 30;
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
    let mut head = [0; HEADER_SIZE];
    let n = File::open(path).ok()?.read_at(0, &mut head).ok()?;
    Some(Header::unpack(&head[..n], path).ok()?.keeps_versions)
}
pub fn refused(why: &str, path: &Path) -> Fault {
    Error::new(Errc::InvalidArgument, why, path).into()
}

/// Files that were found, sorted out by what is known about them.
#[derive(Default)]
struct Sorted {
    /// Folders, and files that are as they were.
    items: Vec<Item>,
    /// Those to be read, and what there was of them before.
    changed: Vec<Found>,
    before: HashMap<PathBuf, Vec<Item>>,
    /// The version that has most of them, and its list.
    base: Option<(usize, Vec<Item>)>,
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
    /// The archive, if it is there. From here on nobody else can add a version.
    fn open(&self) -> Res<Option<Container>> {
        let target = self.target;
        let only_own = "Only archives of Furl's own kind can keep versions.";
        let file = match File::open_to_change(target, false) {
            Ok(file) => file,
            Err(e) if e.code == Errc::NotFound && !matches!(self.what, What::Changes(_)) => {
                if kind_of_new(target, self.options) != Format::Furl {
                    return Err(refused(only_own, target));
                }
                return Ok(None);
            }
            Err(e) => return Err(e.into()),
        };
        let c = Container::of(file, &self.options.password, None, Some(&VERSIONS), self.stop).map_err(|e| match e {
            Fault::Error(e) if e.code == Errc::NotAnArchive => refused(only_own, target),
            e => e,
        })?;
        if c.start != 0 {
            return Err(refused("An archive that unpacks itself cannot keep versions.", target));
        }
        Ok(Some(c))
    }

    fn scan(
        &self, inputs: &[Input], pool: &Pool, taken: &HashSet<String>, skipped: &mut Vec<Skipped>,
    ) -> Res<Vec<Found>> {
        let _span = trace::span("(scan)");
        let (target, status) = (self.target, self.status);
        let count = |f: &Found| {
            status.bytes_total.fetch_add(f.size, Ordering::Relaxed);
            status.files_total.fetch_add(u32::from(!f.folder), Ordering::Relaxed);
            !self.stop.stopped()
        };
        let (mut found, problems) = match self.what {
            What::Made(look) => (look()?, Vec::new()),
            _ => io::scan(inputs, &self.options.exclude, pool, &count)?,
        };
        if matches!(self.what, What::Made(_)) {
            found.iter().for_each(|f| _ = count(f));
        }
        skipped.add_each(problems);
        leave_out_names(&mut found, skipped);
        // never swallow the archive itself
        let leaf = |p: &Path| io::key_of(&p.file_name().unwrap_or_default().to_string_lossy());
        let own_name = leaf(target);
        found.retain(|f| f.folder || leaf(&f.source) != own_name || !io::same_file(&f.source, target));
        make_unique(&mut found, taken);
        Ok(found)
    }

    /// Finds out which files are as some version has them. Those with the same size and date are, unless they have changed while that
    /// version was being made: then the date does not tell.
    fn sort_out(&self, found: Vec<Found>, c: Option<&Container>, older: &mut Older) -> Res<Sorted> {
        let _span = trace::span("(sort out)");
        let mut out = Sorted::default();
        let mut open: Vec<Found> = Vec::new();
        for f in found {
            if f.folder {
                let Found { name: path, modified, attributes, .. } = f;
                out.items.add(Item { path, folder: true, modified, attributes, ..Default::default() });
            } else {
                open.add(f);
            }
        }
        let versions = c.and_then(|c| c.book.as_ref()).map_or(0, |b| b.versions.len());
        let last = versions.checked_sub(1);
        let mut most = 0;
        // An archive can have versions of different folders. But a file that the last few do not have is most likely a new one.
        let mut in_vain = 0;
        let mut k = last;
        while let (Some(number), Some(c)) = (k, c) {
            if Some(number) != last && (open.is_empty() || in_vain == 2) {
                break;
            }
            self.check()?;
            let list = c.items_of(number)?;
            let created = c.book.as_ref().unwrap().versions[number].about.created;
            let mut by_path: HashMap<String, usize> = HashMap::new();
            for (i, x) in list.iter().enumerate().filter(|(_, x)| !x.folder) {
                by_path.make_room();
                by_path.insert(io::key_of(&x.path), i);
                older.knows(x);
            }
            let (mut rest, mut hits) = (Vec::new(), 0);
            for mut f in open {
                let Some(&i) = by_path.get(&io::key_of(&f.name)) else {
                    rest.add(f);
                    continue;
                };
                let x = &list[i];
                hits += 1;
                let as_before = (x.size, x.modified) == (f.size, f.modified);
                if as_before && !self.options.read_all && x.modified.saturating_add(TWO_SECONDS) < created {
                    self.status.bytes_done.fetch_add(x.size, Ordering::Relaxed);
                    self.status.files_done.fetch_add(1, Ordering::Relaxed);
                    older.takes(x);
                    out.items.add(Item { path: f.name, attributes: f.attributes, ..x.clone() });
                    continue;
                }
                f.older = (x.size != 0).then_some((x.start, x.size));
                out.before.make_room();
                out.before.entry(f.source.clone()).or_default().add(Item { path: f.name.clone(), ..x.clone() });
                out.changed.add(f);
            }
            open = rest;
            in_vain = if hits == 0 { in_vain + 1 } else { 0 };
            if hits > most || Some(number) == last {
                (most, out.base) = (hits, Some((number, list)));
            }
            k = number.checked_sub(1);
        }
        out.changed.add_each(open);
        Ok(out)
    }

    /// What cannot be read stays as it was in the version before, and people are told. A folder that cannot be listed does not count
    /// as empty.
    fn keep_unread(&self, found: &[(PathBuf, String)], skipped: &[Skipped], sorted: &Sorted, items: &mut Vec<Item>) {
        let mut there: HashSet<String> = HashSet::new();
        let mut is_new = |path: &str| {
            there.make_room();
            there.insert(io::key_of(path))
        };
        items.iter().for_each(|x| {
            is_new(&x.path);
        });
        for s in skipped.iter().filter(|s| s.reason.code != Errc::NotFound) {
            let mut more: Vec<&Item> = sorted.before.get(&s.path).into_iter().flatten().collect();
            if let (Some((_, name)), Some((_, list))) = (found.iter().find(|f| f.0 == s.path), &sorted.base) {
                let below = io::key_of(name) + "/";
                more.add_each(list.iter().filter(|x| io::key_of(&x.path).starts_with(&below)));
            }
            for x in more {
                if is_new(&x.path) {
                    items.add(x.clone());
                }
            }
        }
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
        let mut there = self.open()?;
        let began = io::now();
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
        let found = self.scan(inputs, &pool, &taken, &mut stats.skipped)?;
        self.complain(&stats.skipped)?;
        if let (What::Changes(request), Some(c)) = (self.what, &there) {
            let going = Going::new(request, &found, &HashSet::new());
            staying.add_each(c.index.items.iter().filter(|x| !going.takes(&x.path, &x.path)).cloned());
        }
        // folders that nobody could look into, by their names in the archive
        let folders: Vec<(PathBuf, String)> = found
            .iter()
            .filter(|f| f.folder && stats.skipped.iter().any(|s| s.path == f.source))
            .map(|f| (f.source.clone(), f.name.clone()))
            .collect();
        status.phase(Phase::Compressing);
        self.check()?;

        // an ordinary archive becomes the first version of one that keeps them
        let book = there.as_ref().and_then(|c| c.book.as_ref());
        if book.is_some_and(|b| b.lost_the_newest) {
            let why = "The newest version in there was damaged. This one takes its place.";
            stats.skipped.push(Skipped { path: target.into(), reason: Error::new(Errc::Unsupported, why, target) });
        }
        let end = book.map(|b| [b.ledger.end, b.ledger.stream, b.ledger.held]);
        let _undo = there.as_ref().zip(book).map(|(c, book)| Undo::new(c.file.clone(), &book.ledger));
        let mut older = Older::new(there.as_ref());
        let mut sorted = self.sort_out(found, there.as_ref(), &mut older)?;
        staying.iter().for_each(|x| older.takes(x));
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
        w.add(changed, &mut stats.skipped)?;
        self.complain(&stats.skipped[known..])?;
        let written = w.stop_here();
        let prints = if written.prints.is_empty() { None } else { older.into_prints() };

        let mut items = core::mem::take(&mut sorted.items);
        items.add_each(staying);
        items.add_each(written.items.iter().cloned());
        self.keep_unread(&folders, &stats.skipped, &sorted, &mut items);
        let read = written.items.iter().map(|x| x.size).sum();
        items.iter_mut().for_each(settle);
        put_in_order(&mut items);
        let files = items.iter().filter(|x| !x.folder).count() as u32;
        let about = Version {
            created: began,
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
        let finished = finish(&mut there, written, kept, about, options, &items, base, prints, &pool, stop)?;
        let v = finished.version;
        (stats.files, stats.folders, stats.bytes_in) = (v.files, v.folders, v.bytes);
        (stats.archive, stats.bytes_packed) = (finished.archive, finished.size);
        status.bytes_packed.store(finished.size, Ordering::Relaxed);
        (stats.version, stats.seconds) = (Some(v), status.seconds());
        pool.trim_memory();
        Ok(stats)
    }
}

struct Finished {
    version: Version,
    archive: PathBuf,
    size: u64,
}
/// Writes down what there is now, and lets it count. `there`: the archive so far; it is closed if another file takes its place. `kept`: how
/// many of the groups come from there in that case.
#[expect(clippy::too_many_arguments)]
fn finish(
    there: &mut Option<Container>, mut written: Written, kept: usize, mut about: Version, options: &CreateOptions,
    items: &[Item], base: Option<(usize, &[Item])>, prints: Option<Prints>, pool: &Pool, stop: &StopToken,
) -> Res<Finished> {
    let _span = trace::span("(finish version)");
    let mut groups: Vec<Group> = Vec::new();
    let mut book = Book::new();
    let mut first = None;
    if let Some(c) = there {
        if let Some(b) = c.book.take() {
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
        book.add(Edition { about, level, ..Default::default() }, &items, None, &groups, &mut scribe)?;
        book.ledger.next_version = 2;
    }
    groups.add_each(core::mem::take(&mut written.groups));
    if let Some(Prints { mut all, mut counts, .. }) = prints {
        all.add_each(core::mem::take(&mut written.prints));
        scribe.shelve(&mut book.ledger.prints, &mut counts, all.len(), |from| write_prints(&all[from..]))?;
    }
    about.number = book.ledger.next_version as u32;
    book.ledger.next_version += 1;
    let edition = Edition { about: about.clone(), level: options.level, ..Default::default() };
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
    let bytes = written.items.iter().map(|x| x.size).sum::<u64>();
    let files = if there.is_some() && bytes <= READ_BACK { &written.items[..] } else { &[] };
    let fresh = Fresh { from: end, files, pool, stop };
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
            let mut header = written.header;
            new_header(&mut header);
            let file = new.file();
            file.write_at(0, &header.pack())?;
            file.set_size(ledger.end)?;
            turn_page(file, ledger, &cipher, fresh)?;
            // the old content comes from where it came from
            let mark = if there.is_some() { io::web_mark(new.target()) } else { Vec::new() };
            *there = None; // before it can be replaced
            new.put_in_place(&mark, false)?
        }
    };
    Ok(Finished { version: about, archive, size: ledger.end })
}

fn work_on(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
    what: What,
) -> Result<Stats> {
    let status = Status::new(Phase::Scanning);
    let work = Work { target: archive, options, status: &status, stop, what };
    reporting(&status, progress, || attempt(|| work.run(inputs))).map_err(|e| e.into_error(archive))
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
