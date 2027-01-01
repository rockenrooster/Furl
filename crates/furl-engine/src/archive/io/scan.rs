//! Lists what is on the disk.
use core::ops::Bound;
use core::sync::atomic::{AtomicBool, Ordering};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::names::{order_in_folder, wildcard_match};
use super::{
    File, Fresh, HAS_LINKS, MadeUp, archive_name, error_of, facts_of, key_of_path, list_folder, usual_path, volume_with,
};
use crate::archive::attributes::{HIDDEN, SYSTEM, is_link};
use crate::base::agenda::Agenda;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, lock};
use crate::base::{Fault, Res};
use crate::{Errc, Error, Input, LinkOutside, Result, Skipped};

/// What the system says about a file or folder.
#[derive(Clone, Copy, Default, Debug)]
pub struct Facts {
    pub size: u64,
    pub modified: u64,
    /// Since when it has been there as it is, as far as the system knows. A file that was copied, unpacked or renamed can have a much older date. 0: nobody knows.
    pub since: u64,
    /// Which file it is, see `which_of`. 0: nobody knows.
    pub which: u64,
    pub attributes: u32,
    pub folder: bool,
    /// What is in the folder goes into the archive as well.
    pub go_inside: bool,
    /// A link, on Windows. Of one to a file the rest is about the file. `Links` says whether to go through one to a folder.
    pub link: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Found {
    pub source: PathBuf,
    /// Archive path, '/' separated. What is no Unicode on disk has a replacement character here.
    pub name: String,
    pub size: u64,
    pub modified: u64,
    /// See `Facts`.
    pub since: u64,
    pub which: u64,
    pub attributes: u32,
    pub folder: bool,
    /// What an earlier version of the archive has of it: where that begins in the stream, and its size.
    pub older: Option<(u64, u64)>,
    /// There is no such file: this is what is read instead.
    pub made: Option<Arc<dyn MadeUp>>,
    /// It is read from a copy of its drive, see `Copies`.
    pub way: Option<Arc<Way>>,
    /// Its folder says what it is like, and it could not be asked itself. Or nobody can tell whose file the version before has. Whoever wants to know has to read it.
    pub unsure: bool,
}

impl Found {
    fn new(source: PathBuf, name: String, facts: &Facts) -> Self {
        let Facts { size, modified, since, which, attributes, folder, .. } = *facts;
        Self { source, name, size, modified, since, which, attributes, folder, ..Default::default() }
    }
    /// Where to read it.
    pub fn here(&self) -> Cow<'_, Path> {
        place(&self.way, &self.source)
    }
    /// The file, or where the link leads.
    pub fn open(&self) -> Result<File> {
        match &self.made {
            Some(made) => Ok(File::made_up(made.clone(), &self.source)),
            None if is_link(self.attributes) => File::open_link(&self.here()),
            // the one that was found on the disk, also if an archive elsewhere has the same path
            None => File::open_here(&self.here()),
        }
    }
    /// Nobody else can change it while it is open. Fails if that is not certain.
    pub fn open_still(&self) -> Result<File> {
        match &self.made {
            Some(made) if made.is_still() => self.open(),
            // what it is made of is another matter
            Some(_) => Err(Errc::AccessDenied.into()),
            None => File::open_still(&self.here()),
        }
    }
}

/// Copies of some drives, all of them made at the same moment, see `image::Moment`. Files are read from there, so nobody is in the way who has them open. Their names, and what is said about them, are always those that they have on the drives themselves.
#[derive(Default, Debug)]
pub struct Copies {
    /// What people call a drive, and where its copy is.
    drives: Vec<(PathBuf, PathBuf)>,
    /// Inputs, and places that links led to, on other drives.
    others: Mutex<BTreeSet<PathBuf>>,
}
/// Nobody follows more of them one after the other, and Windows does not either.
const MOST_LINKS: u32 = 63;
const LINK_HAS_CHANGED: &str = "This link was changed during the backup, so Furl left out what it leads to.";
/// How to get from a file or folder to its copy, and to those of all that lies in there.
#[derive(Debug)]
pub struct Way {
    from: PathBuf,
    to: PathBuf,
}
impl Copies {
    pub fn new(drives: Vec<(PathBuf, PathBuf)>) -> Self {
        Self { drives, ..Default::default() }
    }
    /// What was read as it is, because there is no copy of its drive.
    pub fn others(&self) -> Vec<PathBuf> {
        lock(&self.others).iter().cloned().collect()
    }
    /// The drive on which that lies, and where its copy is. `own`: where the drive begins. It can be seen in a folder of another one, and have no copy although that one has.
    fn copy_of(&self, real: &Path, own: &Path) -> Option<&(PathBuf, PathBuf)> {
        self.drives.iter().find(|(drive, _)| real.starts_with(drive) && (own == drive || !own.starts_with(drive)))
    }
    /// Whether all links on the way to this place, and those on the way to where they lead, say the same on the drives as in their copies. Windows follows them on the drives, and there somebody can have
    /// changed them since the copies were made.
    fn leads_as_before(&self, path: &Path) -> bool {
        // from its beginning on, the first part last
        let parts = |path: &Path| -> Vec<OsString> { path.components().rev().map(|x| x.as_os_str().into()).collect() };
        let (mut rest, mut at) = (parts(&std::path::absolute(path).unwrap_or(path.into())), PathBuf::new());
        let mut links = 0;
        while let Some(part) = rest.pop() {
            if part == ".." {
                at.pop();
                continue;
            }
            let folder = at.clone();
            at.push(part);
            // "C:" alone is where this program is on that drive
            if !at.has_root() {
                continue;
            }
            if at.parent().is_none() {
                // a drive can be another name for a folder
                at = std::fs::canonicalize(&at).map_or(at, |real| usual_path(&real));
                continue;
            }
            let to = std::fs::read_link(&at).ok();
            if let Some((drive, copy)) = self.copy_of(&at, &drive_with(&at))
                && let Ok(inside) = at.strip_prefix(drive)
                && std::fs::read_link(below(copy, inside)).ok() != to
            {
                return false;
            }
            // a drive that is seen in a folder is no link, although it looks like one
            let Some(to) = to.filter(|to| !to.to_string_lossy().contains("Volume{")) else { continue };
            links += 1;
            if links > MOST_LINKS {
                return true; // they lead in circles, and whoever follows them says so
            }
            rest.extend(parts(&folder.join(usual_path(&to))));
            at = PathBuf::new();
        }
        true
    }
    /// None if there is no copy of the drive on which that really lies.
    fn way(&self, path: &Path) -> Option<Arc<Way>> {
        // Somebody can have deleted it since the copy was made, and there it still is. Then the nearest folder says where that is. None of what is missing was a link (`leads_as_before`).
        let (mut there, mut gone) = (path, Vec::new());
        let real = loop {
            match std::fs::canonicalize(there) {
                Ok(real) => break real,
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return None,
                // without a name it is a drive, or ends with ".."
                Err(_) => gone.push(there.file_name()?),
            }
            there = there.parent()?;
        };
        self.way_to(path, &gone.iter().rev().fold(real, |folder, leaf| folder.join(leaf)))
    }
    /// The same for a link that leads to `real`: what is behind it can lie on another drive than the link.
    fn way_to(&self, link: &Path, real: &Path) -> Option<Arc<Way>> {
        let real = usual_path(real);
        let Some((drive, copy)) = self.copy_of(&real, &drive_with(&real)) else {
            lock(&self.others).insert(real);
            return None;
        };
        Some(Arc::new(Way { from: link.into(), to: below(copy, real.strip_prefix(drive).ok()?) }))
    }
}
/// Where the drive begins on which that really lies, as people see it.
pub fn drive_with(real: &Path) -> PathBuf {
    volume_with(real).unwrap_or_else(|_| real.into())
}
fn below(folder: &Path, rest: &Path) -> PathBuf {
    if rest.as_os_str().is_empty() { folder.into() } else { folder.join(rest) }
}
fn place<'a>(way: &Option<Arc<Way>>, path: &'a Path) -> Cow<'a, Path> {
    let copy = way.as_ref().and_then(|way| Some(below(&way.to, path.strip_prefix(&way.from).ok()?)));
    copy.map_or(Cow::Borrowed(path), Cow::Owned)
}

/// What was left out, or a folder that nobody could look into, and its name in the archive.
pub type Missed = (Skipped, String);

/// The link is there, what it leads to may not be.
pub fn of_a_link(e: Error) -> Error {
    match e.code {
        Errc::NotFound => Error { detail: "Couldn't find the file or folder this link points to.".into(), ..e },
        _ => e,
    }
}

/// Asks for size and date of the files themselves instead of what their folders say about them. It is quickest if those of the same folder come one after the other.
pub fn refresh<'a>(files: impl Iterator<Item = &'a mut Found>) {
    ask_each(files, |fresh, file| {
        let now = fresh.ask(&file.here());
        match now {
            Ok(now) => {
                (file.size, file.modified, file.since, file.which) = (now.size, now.modified, now.since, now.which);
            }
            Err(_) => file.unsure = true,
        }
    });
}
/// The same, but only where it takes next to no time, as on the disks of this PC. All others stay as their folders have said.
pub fn refresh_if_quick<'a>(files: impl Iterator<Item = &'a mut Found>) {
    ask_each(files, |fresh, file| {
        let now = fresh.ask_quickly(&file.here());
        match now {
            Some(now) => {
                (file.size, file.modified, file.since, file.which) = (now.size, now.modified, now.since, now.which);
            }
            None => file.which = 0,
        }
    });
}
fn ask_each<'a>(files: impl Iterator<Item = &'a mut Found>, ask: impl Fn(&Fresh, &mut Found)) {
    let mut last: Option<(PathBuf, Fresh)> = None;
    for file in files.filter(|f| !f.folder && f.made.is_none() && !is_link(f.attributes)) {
        let here = file.here();
        let folder = here.parent().unwrap_or(Path::new(""));
        if last.as_ref().is_none_or(|(at, _)| at != folder) {
            last = Some((folder.into(), Fresh::new(folder)));
        }
        drop(here);
        ask(&last.as_ref().unwrap().1, file);
    }
}

/// Whether something of this name is left out.
pub fn is_excluded(leaf: &OsStr, exclude: &[String]) -> bool {
    !exclude.is_empty() && {
        let shown = archive_name(leaf);
        exclude.iter().any(|p| wildcard_match(p, &shown))
    }
}
/// Files and folders, as they are really called, and everything below them.
#[derive(Default)]
pub struct Places(BTreeSet<PathBuf>);
impl Places {
    pub fn add(&mut self, more: Places) {
        self.0.extend(more.0);
    }
    /// But not what is left out by its name, nor what lies in such a folder: nobody gets that by going to these places.
    fn have(&self, to: &Path, exclude: &[String]) -> bool {
        let is_open = |rest: &Path| !rest.components().any(|x| is_excluded(x.as_os_str(), exclude));
        to.ancestors().any(|x| self.0.contains(x) && to.strip_prefix(x).is_ok_and(is_open))
    }
}
/// What becomes of links that lead out of what is packed.
#[derive(Clone, Copy)]
pub enum Outward<'a> {
    Follow,
    LeaveOut,
    Agreed(&'a Agreed),
}

/// What somebody has said who was asked.
#[derive(Default)]
pub struct Agreed {
    /// Links that lead there are followed. All others are left out.
    pub places: Places,
    /// Links that somebody was shown and did not want, by `key_of_path()` of what they are really called. What these led to is not missed either when nobody finds it any more.
    pub refused: HashSet<OsString>,
    /// The names in the archive under which they were found.
    pub names: Vec<String>,
}

/// Which links to folders are followed.
///
/// Those that lie in what is packed all are, so that a folder comes out as people see it. Of others, which are only found behind a link, each place is
/// entered once, and only if it is not packed anyway: projects can have hundreds of links to each other, and more ways through them than anybody
/// can go. Whoever walks through folders looks at these when all else is done, in an order that does not depend on chance.
pub struct Links<'a> {
    /// What is packed.
    roots: Places,
    /// Names that are left out.
    exclude: &'a [String],
}
impl<'a> Links<'a> {
    /// `exclude`: names that are left out, those of inputs as well. An input that is missing counts like any other: what leads to it does not lead elsewhere, but is missing as well.
    pub fn of(inputs: impl Iterator<Item = PathBuf>, exclude: &'a [String]) -> Self {
        let named = inputs.filter(|path| !path.file_name().is_some_and(|leaf| is_excluded(leaf, exclude)));
        let roots = named.map(|path| real_path(&std::path::absolute(&path).unwrap_or(path)));
        Self { roots: Places(roots.collect()), exclude }
    }
    /// Whether what is there, as it is really called, is packed anyway.
    fn pack(&self, to: &Path) -> bool {
        self.roots.have(to, self.exclude)
    }
    /// An error if people have to be told that something is missing.
    pub fn look(&self, link: &Path, attributes: u32, folder: &Path) -> Result<Lead> {
        // There are some in every profile that lead old programs to the new places, and Windows lets nobody look through them.
        if attributes & (HIDDEN | SYSTEM) == HIDDEN | SYSTEM {
            return Ok(Lead::Nowhere);
        }
        let real = |path: &Path| {
            let problem = |e: std::io::Error| of_a_link(error_of(e.raw_os_error().unwrap_or_default() as u32, link));
            std::fs::canonicalize(path).map_err(problem)
        };
        let to = self.judge(real(link)?, &real(folder)?, link.file_name());
        to.ok_or_else(|| {
            Error::new(Errc::Unsupported, "Furl skipped this link because it points to an entire drive.", link)
        })
    }
    /// `to`, `here`: where the link leads, and where it lies, as these are really called. None if that is a drive.
    fn judge(&self, to: PathBuf, here: &Path, leaf: Option<&OsStr>) -> Option<Lead> {
        // one that has no letter is called like the folder that it is seen in
        if to.parent().is_none() || leaf.is_some_and(|leaf| to == here.join(leaf)) {
            return None;
        }
        // in the order of paths, what lies in a folder comes right behind it
        let next = self.roots.0.range::<Path, _>((Bound::Excluded(&*to), Bound::Unbounded)).next();
        let is_above = next.is_some_and(|root| root.starts_with(&to));
        Some(if is_above || here.starts_with(&to) { Lead::Back(to) } else { Lead::To(to) })
    }
}
#[derive(PartialEq, Eq, Debug)]
pub enum Lead {
    To(PathBuf),
    /// To a folder that it lies in, or that holds what is packed. Nobody goes there.
    Back(PathBuf),
    /// Nobody would miss anything.
    Nowhere,
}
/// The places that links have led to.
#[derive(Default)]
pub struct Entered(Places);
impl Entered {
    pub fn add(&mut self, to: PathBuf) {
        self.0.0.insert(to);
    }
    /// Whether what is there is packed already.
    fn knows(&self, to: &Path, links: &Links) -> bool {
        links.pack(to) || self.0.have(to, links.exclude)
    }
    /// For a link that was found behind another one: whether nobody has been there so far.
    pub fn enter(&mut self, to: PathBuf, links: &Links) -> bool {
        !self.knows(&to, links) && self.0.0.insert(to)
    }
}
/// One that leads out of everything that is packed. The same link can be found in several ways, but people hear of it once.
#[derive(PartialEq, Eq, PartialOrd, Ord, Clone)]
pub struct Outside {
    /// As it is really called.
    real: PathBuf,
    /// It was found behind another one.
    behind: bool,
    /// Something comes into the archive if somebody goes there.
    can_follow: bool,
    link: LinkOutside,
    /// Where it leads, as that is really called.
    to: PathBuf,
    /// In the archive.
    name: String,
}
/// What this is really called. Of what is not there any more, a part may be.
fn real_path(path: &Path) -> PathBuf {
    let real = path.ancestors().find_map(|x| {
        let (there, rest) = (std::fs::canonicalize(x).ok()?, path.strip_prefix(x).ok()?);
        Some(if rest.as_os_str().is_empty() { there } else { there.join(rest) })
    });
    real.unwrap_or_else(|| path.into())
}
/// What a link leads to, as that is really called, also if it is not there. None if this is no link. `here`: the folder that the link lies in.
fn target_of(link: &Path, here: &Path) -> Option<PathBuf> {
    std::fs::canonicalize(link).ok().or_else(|| Some(real_path(&here.join(std::fs::read_link(link).ok()?))))
}
/// A link that nobody can judge before all others have been followed.
struct Later {
    path: PathBuf,
    name: String,
    to: PathBuf,
}

/// Folders are listed side by side, but everything ends up in the order one thread would have found it.
struct Folder {
    path: PathBuf,
    /// In the archive.
    name: String,
    /// It has been reached through a link.
    behind: bool,
    /// See `Found::way`.
    way: Option<Arc<Way>>,
    listing: OnceLock<Listing>,
}
impl Folder {
    fn name_of(&self, leaf: &str) -> String {
        if self.name.is_empty() { leaf.into() } else { format!("{}/{leaf}", self.name) }
    }
}
#[derive(Default)]
struct Listing {
    entries: Vec<Found>,
    folders: Vec<Arc<Folder>>,
    problems: Vec<Missed>,
}
struct Scan<'a> {
    exclude: &'a [String],
    inputs: &'a [Input],
    outward: Outward<'a>,
    copies: Option<&'a Copies>,
    /// As soon as there is one.
    links: OnceLock<Links<'a>>,
    entered: Mutex<Entered>,
    /// Those that lie behind another one.
    later: Mutex<Vec<Later>>,
    back: Mutex<Vec<Later>>,
    outside: Mutex<Vec<Outside>>,
    declined: Mutex<HashSet<OsString>>,
    on_found: Mutex<&'a (dyn Fn(&Found) -> bool + Sync)>,
    cancelled: AtomicBool,
}
impl<'a> Scan<'a> {
    fn links(&self) -> &Links<'a> {
        self.links.get_or_init(|| Links::of(self.inputs.iter().map(source_of), self.exclude))
    }
    fn note(&self, f: &Found) -> bool {
        let on_found = lock(&self.on_found);
        if !on_found(f) {
            self.cancelled.store(true, Ordering::Relaxed);
        }
        !self.cancelled.load(Ordering::Relaxed)
    }
    /// Whether this is a link that leads out of everything that is packed, and where to. `lead`: what `Links` says of one to a folder.
    fn way_out(
        &self, link: &Path, facts: &Result<Facts>, lead: Option<&Result<Lead>>, folder: &Folder,
    ) -> Option<Outside> {
        let here = || std::fs::canonicalize(&folder.path).unwrap_or_else(|_| folder.path.clone());
        let to = match (facts, lead) {
            _ if HAS_LINKS => return None,
            (Ok(facts), None) if !facts.link => return None,
            (_, Some(Ok(Lead::Nowhere))) => return None,
            (_, Some(Ok(Lead::To(to) | Lead::Back(to)))) => to.clone(),
            // a link to a file, or one that nobody can follow
            _ => target_of(link, &here())?,
        };
        if self.links().pack(&to) {
            return None;
        }
        let can_follow = facts.is_ok() && lead.is_none_or(|lead| matches!(lead, Ok(Lead::To(_))));
        let leaf = link.file_name().unwrap_or_default();
        let real = here().join(leaf);
        let link = LinkOutside { path: link.into(), to: usual_path(&to) };
        let name = folder.name_of(&archive_name(leaf));
        Some(Outside { real, behind: folder.behind, can_follow, link, to, name })
    }
    fn follows(&self, x: &Outside) -> bool {
        match self.outward {
            Outward::Follow => true,
            Outward::LeaveOut => false,
            // Of what nobody can follow, people hear in the same way as of everything else that is missing: they have not been asked about it, and an earlier version may have what is there.
            Outward::Agreed(agreed) if x.can_follow => agreed.places.have(&x.to, self.exclude),
            Outward::Agreed(agreed) => !agreed.refused.contains(&key_of_path(&x.real)),
        }
    }
    fn read(&self, folder: &Folder) -> Listing {
        let mut l = Listing::default();
        let mut all = Vec::new();
        let done = list_folder(&place(&folder.way, &folder.path), |leaf, facts| {
            let shown = archive_name(&leaf);
            let order = order_in_folder(&shown);
            if is_excluded(&leaf, self.exclude) {
                return true;
            }
            let path = folder.path.join(&leaf);
            let to_folder = facts.as_ref().ok().filter(|facts| facts.link && facts.folder);
            let lead = to_folder.map(|facts| self.links().look(&path, facts.attributes, &folder.path));
            if let Some(out) = self.way_out(&path, &facts, lead.as_ref(), folder) {
                let (follows, real) = (self.follows(&out), key_of_path(&out.real));
                if !follows || out.can_follow {
                    lock(&self.outside).add(out);
                }
                if !follows {
                    let mut declined = lock(&self.declined);
                    declined.make_room();
                    declined.insert(real);
                    return true;
                }
            }
            let name = folder.name_of(&shown);
            let facts = match facts {
                Ok(facts) => facts,
                Err(reason) => {
                    l.problems.add((Skipped { path, reason }, name));
                    return true;
                }
            };
            let has_changed = facts.link
                && !matches!(lead, Some(Ok(Lead::Nowhere) | Err(_)))
                && self.copies.is_some_and(|copies| !copies.leads_as_before(&path));
            let changed = || Error::new(Errc::Io, LINK_HAS_CHANGED, &path);
            let lead = match lead {
                Some(_) if has_changed => Some(Err(changed())),
                None if has_changed => {
                    l.problems.add((Skipped { reason: changed(), path }, name));
                    return true;
                }
                lead => lead,
            };
            let mut x = Found::new(path, name, &facts);
            x.way = match (self.copies, &lead) {
                (Some(copies), Some(Ok(Lead::To(to)))) => copies.way_to(&x.source, to),
                (Some(copies), None) if facts.link => copies.way(&x.source),
                _ => folder.way.clone(),
            };
            let mut inside = facts.go_inside.then_some(folder.behind);
            match lead {
                None | Some(Ok(Lead::Nowhere)) => {}
                Some(Ok(Lead::Back(to))) => {
                    lock(&self.back).add(Later { path: x.source.clone(), name: x.name.clone(), to });
                }
                Some(Ok(Lead::To(to))) => {
                    x.modified = facts_of(&x.here()).map_or(x.modified, |real| real.modified);
                    if folder.behind {
                        lock(&self.later).add(Later { path: x.source.clone(), name: x.name.clone(), to });
                    } else {
                        lock(&self.entered).add(to);
                        inside = Some(true);
                    }
                }
                Some(Err(reason)) => l.problems.add((Skipped { path: x.source.clone(), reason }, x.name.clone())),
            }
            let go_on = self.note(&x);
            all.add((order, x, inside));
            go_on
        });
        if let Err(reason) = done {
            // nobody knows a copy by its name
            let (path, reason) = (folder.path.clone(), Error { path: folder.path.clone(), ..reason });
            l.problems.add((Skipped { path, reason }, folder.name.clone()));
        }
        // Not every disk lists its files in an order. An archive should not depend on that.
        all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (_, x, inside) in all {
            if let Some(behind) = inside
                && !self.cancelled.load(Ordering::Relaxed)
            {
                let (path, name, way) = (x.source.clone(), x.name.clone(), x.way.clone());
                l.folders.add(Arc::new(Folder { path, name, behind, way, listing: OnceLock::new() }));
            }
            l.entries.add(x);
        }
        l
    }
}
fn list<'a>(scan: &'a Scan<'_>, folder: Arc<Folder>, agenda: &Agenda<'a>) -> Res {
    if scan.cancelled.load(Ordering::Relaxed) {
        return Ok(());
    }
    let listing = scan.read(&folder);
    for sub in &listing.folders {
        let sub = sub.clone();
        agenda.add(move |agenda| list(scan, sub, agenda));
    }
    let _ = folder.listing.set(listing);
    Ok(())
}
fn collect(folder: Arc<Folder>, found: &mut Vec<Found>, missed: &mut Vec<Missed>) {
    // nobody else has it any more, and paths can have thousands of levels
    let mut open = vec![folder];
    while let Some(folder) = open.pop() {
        let Some(listing) = Arc::into_inner(folder).and_then(|f| f.listing.into_inner()) else { continue };
        missed.add_each(listing.problems);
        found.add_each(listing.entries);
        open.add_each(listing.folders.into_iter().rev());
    }
}

/// What an input is on the disk; "folder\\" and "folder" mean the same.
pub fn source_of(input: &Input) -> PathBuf {
    input.source.components().collect()
}
/// What it is called in the archive: empty if only what is in there matters, as for a whole drive.
pub fn name_of(input: &Input) -> String {
    let mut name = input.archive_path.clone();
    if name.is_empty() {
        let full = std::path::absolute(source_of(input)).unwrap_or_default();
        name = archive_name(full.file_name().unwrap_or_default());
    }
    name = name.replace('\\', "/");
    name.truncate(name.trim_end_matches('/').len());
    name
}

/// What there is to pack.
#[derive(Default)]
pub struct Scanned {
    pub found: Vec<Found>,
    pub missed: Vec<Missed>,
    /// Links that lead out of the inputs, each of them once. If these are not followed, also those that nobody can follow, unless somebody has been asked: then these are among `missed`.
    pub outside: Vec<LinkOutside>,
    /// Those of them that could be followed, once for every way that leads to them.
    pub can_follow: Vec<Outside>,
    /// Links to folders that are packed under another name, by their names in the archive and on the disk. Nobody has gone there.
    pub elsewhere: Vec<(String, PathBuf)>,
    /// Links that were left out because of where they lead, by `key_of_path()` of what they are really called.
    pub declined: HashSet<OsString>,
    /// Names of those that somebody was asked about, and did not want.
    pub refused: Vec<String>,
}
impl Scanned {
    /// The links that could be followed, but lead to none of these places, or to something in there that is left out.
    pub fn ways_out(&self, known: &Places, exclude: &[String]) -> Vec<LinkOutside> {
        let mut links: Vec<&Outside> = heap::gather(self.can_follow.iter().filter(|x| !known.have(&x.to, exclude)));
        // in the order of what they are really called
        links.dedup_by(|b, a| a.real == b.real);
        links.sort_unstable_by(|a, b| a.link.cmp(&b.link));
        heap::gather(links.into_iter().map(|x| x.link.clone()))
    }
    /// The same links, which somebody does not want.
    pub fn refuse(&self, agreed: &mut Agreed, exclude: &[String]) {
        for x in self.can_follow.iter().filter(|x| !agreed.places.have(&x.to, exclude)) {
            agreed.refused.make_room();
            agreed.refused.insert(key_of_path(&x.real));
            agreed.names.add(x.name.clone());
        }
    }
    /// Where they lead.
    pub fn places_outside(&self) -> Places {
        Places(self.can_follow.iter().map(|x| x.to.clone()).collect())
    }
}
/// Lists files and folders below the inputs. `copies`: from which they are to be read. `on_found` is told everything at once; the scan is cancelled when it returns false.
pub fn scan(
    inputs: &[Input], exclude: &[String], outward: Outward, copies: Option<&Copies>, pool: &Pool,
    on_found: &(dyn Fn(&Found) -> bool + Sync),
) -> Res<Scanned> {
    let (mut found, mut missed, mut elsewhere) = (Vec::new(), Vec::new(), Vec::new());
    let scan = Scan {
        exclude,
        inputs,
        outward,
        copies,
        links: OnceLock::new(),
        entered: Mutex::default(),
        later: Mutex::default(),
        back: Mutex::default(),
        outside: Mutex::default(),
        declined: Mutex::default(),
        on_found: Mutex::new(on_found),
        cancelled: AtomicBool::new(false),
    };
    for input in inputs {
        let source = source_of(input);
        // What is named goes by the same rules as what lies in a folder: on Linux it is the shell that names everything there.
        if source.file_name().is_some_and(|leaf| is_excluded(leaf, exclude)) {
            continue;
        }
        // people can name a link as well, or something behind one
        let has_changed = copies.is_some_and(|copies| !copies.leads_as_before(&source));
        let way = copies.filter(|_| !has_changed).and_then(|copies| copies.way(&source));
        let facts = if has_changed {
            Err(Error::new(Errc::Io, LINK_HAS_CHANGED, &source))
        } else {
            facts_of(&place(&way, &source))
        };
        let facts = match facts {
            Ok(facts) => facts,
            Err(reason) => {
                let reason = Error { path: source.clone(), ..reason };
                missed.add((Skipped { reason, path: source }, name_of(input)));
                continue;
            }
        };
        let name = name_of(input);
        let f = Found { way: way.clone(), ..Found::new(source.clone(), name.clone(), &facts) };
        if !name.is_empty() {
            scan.note(&f);
            found.push(f);
        }
        if facts.go_inside && !scan.cancelled.load(Ordering::Relaxed) {
            let root = Folder { path: source, name, behind: false, way, listing: OnceLock::new() };
            walk(&scan, vec![Arc::new(root)], pool, &mut found, &mut missed)?;
        }
        if scan.cancelled.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
    }
    loop {
        let mut later = core::mem::take(&mut *lock(&scan.later));
        if later.is_empty() {
            break;
        }
        later.sort_unstable_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
        let mut folders = Vec::new();
        for Later { path, name, to } in later {
            let way = copies.and_then(|copies| copies.way_to(&path, &to));
            if lock(&scan.entered).enter(to, scan.links()) {
                folders.add(Arc::new(Folder { path, name, behind: true, way, listing: OnceLock::new() }));
            } else {
                elsewhere.add((name, path));
            }
        }
        walk(&scan, folders, pool, &mut found, &mut missed)?;
        if scan.cancelled.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
    }
    let mut back = core::mem::take(&mut *lock(&scan.back));
    back.sort_unstable_by(|a, b| (&a.name, &a.path).cmp(&(&b.name, &b.path)));
    let mut told = BTreeSet::new();
    for Later { path, name, to } in back {
        // any number of links can lead there, and each can have been found in several ways: to tell it once for every place is enough
        if !lock(&scan.entered).knows(&to, scan.links()) && told.insert(to) {
            let why = "Furl skipped this link because it points back to a folder that contains it.";
            missed.add((Skipped { reason: Error::new(Errc::Unsupported, why, &path), path }, name));
        }
    }
    let mut all = core::mem::take(&mut *lock(&scan.outside));
    all.sort_unstable();
    let can_follow = heap::gather(all.iter().filter(|x| x.can_follow).cloned());
    all.dedup_by(|b, a| a.real == b.real);
    all.sort_unstable_by(|a, b| a.link.cmp(&b.link));
    let outside = heap::gather(all.into_iter().map(|x| x.link));
    let declined = core::mem::take(&mut *lock(&scan.declined));
    Ok(Scanned { found, missed, outside, can_follow, elsewhere, declined, refused: Vec::new() })
}
fn walk(
    scan: &Scan<'_>, folders: Vec<Arc<Folder>>, pool: &Pool, found: &mut Vec<Found>, missed: &mut Vec<Missed>,
) -> Res {
    if !folders.is_empty() {
        let agenda = Agenda::new(pool);
        agenda.run(folders.len(), usize::MAX, |i| list(scan, folders[i].clone(), &agenda))?;
    }
    folders.into_iter().for_each(|folder| collect(folder, found, missed));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// By their names alone, as no test makes drives: a drive that is seen in a folder of another one has its own copy, or none.
    #[test]
    fn drives_and_their_copies() {
        let copies =
            |drives: &[&str]| Copies::new(drives.iter().map(|x| (x.into(), format!("copy of {x}").into())).collect());
        let both = copies(&["/c", "/c/mounted"]);
        for (all, real, own, want) in [
            (&both, "/c/a", "/c", Some("copy of /c")),
            (&both, "/c/mounted/a", "/c/mounted", Some("copy of /c/mounted")),
            (&both, "/c/mounted", "/c/mounted", Some("copy of /c/mounted")),
            (&both, "/c/another/a", "/c/another", None),
            (&both, "/d/a", "/d", None),
            (&copies(&["/c"]), "/c/mounted/a", "/c/mounted", None),
            // folders that stand for drives in other tests
            (&copies(&["/c/drive"]), "/c/drive/a", "/c", Some("copy of /c/drive")),
            (&copies(&["/c/drive"]), "/c/else/a", "/c", None),
        ] {
            let got = all.copy_of(real.as_ref(), own.as_ref()).map(|x| x.1.as_path());
            assert_eq!(got, want.map(Path::new), "{real} on {own}");
        }
    }
    /// By their names alone: a test that has a link to a real drive could one day clear it away with everything on the drive.
    #[test]
    fn where_links_lead() {
        let (drive, share) = if cfg!(windows) { (r"\\?\X:\", r"\\?\UNC\pc\share\") } else { ("/", "/") };
        let at = |path: &str| Path::new(drive).join(path);
        let roots = Places(BTreeSet::from([at("p/a"), at("p/b/c/file"), at("p-/x")]));
        let links = Links { roots, exclude: &["*.tmp".into(), "omitted".into()] };
        let judge = |to: &Path, here: &str| links.judge(to.into(), &at(here), Some("link".as_ref()));
        // a whole drive or share, and one without a letter
        for to in [Path::new(drive), Path::new(share), &at("p/a/link")] {
            assert_eq!(judge(to, "p/a"), None, "{}", to.display());
        }
        // to where it lies, or to what holds something that is packed
        for (to, here) in
            [("p/a", "p/a"), ("p/a", "p/a/deep/er"), ("p", "p/a"), ("p", "far"), ("p/b", "p/a"), ("p-", "far")]
        {
            assert_eq!(judge(&at(to), here), Some(Lead::Back(at(to))), "{to} from {here}");
        }
        for (to, here) in [("p/a/deep", "p/a"), ("p/a", "far"), ("p/a", "p/a-"), ("p/b/c/d", "p/a"), ("far", "p/a")] {
            assert_eq!(judge(&at(to), here), Some(Lead::To(at(to))), "{to} from {here}");
        }
        // what lies in a place that is packed, or where somebody has been, is known
        let mut entered = Entered::default();
        entered.add(at("far"));
        for (to, new) in
            [("p/a/deep", false), ("far/away", false), ("p/c", true), ("p/c/d", false), ("p/cd", true), ("p", true)]
        {
            assert_eq!(entered.enter(at(to), &links), new, "{to}");
        }
        // but not what is left out there by its name, or lies in such a folder
        for to in ["p/a/omitted", "p/a/x/omitted/y", "p/a/one.tmp", "far/omitted/x"] {
            assert!(entered.enter(at(to), &links), "{to} is not packed");
        }
        assert!(!entered.enter(at("p/a/omitted-not"), &links));
    }
}
