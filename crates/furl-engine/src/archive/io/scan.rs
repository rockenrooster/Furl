//! Lists what is on the disk.
use core::sync::atomic::{AtomicBool, Ordering};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use super::names::{order_in_folder, wildcard_match};
use super::{File, MadeUp, archive_name, facts_of, list_folder};
use crate::archive::attributes::is_link;
use crate::base::agenda::Agenda;
use crate::base::heap::Roomy;
use crate::base::pool::{Pool, lock};
use crate::base::{Fault, Res};
use crate::{Input, Result, Skipped};

/// What the system says about a file or folder.
#[derive(Clone, Copy, Default, Debug)]
pub struct Facts {
    pub size: u64,
    pub modified: u64,
    pub attributes: u32,
    pub folder: bool,
    /// What is in the folder goes into the archive as well. Links to folders are not followed.
    pub go_inside: bool,
}

#[derive(Clone, Default, Debug)]
pub struct Found {
    pub source: PathBuf,
    /// Archive path, '/' separated. What is no Unicode on disk has a replacement character here.
    pub name: String,
    pub size: u64,
    pub modified: u64,
    pub attributes: u32,
    pub folder: bool,
    /// What an earlier version of the archive has of it: where that begins in the stream, and its size.
    pub older: Option<(u64, u64)>,
    /// There is no such file: this is what is read instead.
    pub made: Option<Arc<dyn MadeUp>>,
}

impl Found {
    fn new(source: PathBuf, name: String, facts: &Facts) -> Self {
        let Facts { size, modified, attributes, folder, .. } = *facts;
        Self { source, name, size, modified, attributes, folder, older: None, made: None }
    }
    /// The file, or where the link leads.
    pub fn open(&self) -> Result<File> {
        match &self.made {
            Some(made) => Ok(File::made_up(made.clone(), &self.source)),
            None if is_link(self.attributes) => File::open_link(&self.source),
            None => File::open(&self.source),
        }
    }
    /// Nobody else can change it while it is open. Fails if that is not certain.
    pub fn open_still(&self) -> Result<File> {
        if self.made.as_ref().is_some_and(|m| m.is_still()) { self.open() } else { File::open_still(&self.source) }
    }
}

/// Asks for the size of the file itself instead of what its folder says about it.
pub fn refresh_size(file: &mut Found) {
    if !is_link(file.attributes)
        && file.made.is_none()
        && let Ok(facts) = facts_of(&file.source)
    {
        file.size = facts.size;
    }
}

/// Folders are listed side by side, but everything ends up in the order one thread would have found it.
struct Folder {
    path: PathBuf,
    /// In the archive.
    name: String,
    listing: OnceLock<Listing>,
}
#[derive(Default)]
struct Listing {
    entries: Vec<Found>,
    folders: Vec<Arc<Folder>>,
    problems: Vec<Skipped>,
}
struct Scan<'a> {
    exclude: &'a [String],
    on_found: Mutex<&'a (dyn Fn(&Found) -> bool + Sync)>,
    cancelled: AtomicBool,
}
impl Scan<'_> {
    fn note(&self, f: &Found) -> bool {
        let on_found = lock(&self.on_found);
        if !on_found(f) {
            self.cancelled.store(true, Ordering::Relaxed);
        }
        !self.cancelled.load(Ordering::Relaxed)
    }
    fn read(&self, folder: &Folder) -> Listing {
        let mut l = Listing::default();
        let mut all = Vec::new();
        let done = list_folder(&folder.path, |leaf, facts| {
            let shown = archive_name(&leaf);
            let order = order_in_folder(&shown);
            if self.exclude.iter().any(|p| wildcard_match(p, &shown)) {
                return true;
            }
            let facts = match facts {
                Ok(facts) => facts,
                Err(reason) => {
                    l.problems.add(Skipped { path: folder.path.join(&leaf), reason });
                    return true;
                }
            };
            let name = if folder.name.is_empty() { shown } else { format!("{}/{shown}", folder.name) };
            let x = Found::new(folder.path.join(&leaf), name, &facts);
            let go_on = self.note(&x);
            all.add((order, x, facts.go_inside));
            go_on
        });
        if let Err(reason) = done {
            l.problems.add(Skipped { path: folder.path.clone(), reason });
        }
        // Not every disk lists its files in an order. An archive should not depend on that.
        all.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        for (_, x, go_inside) in all {
            if go_inside && !self.cancelled.load(Ordering::Relaxed) {
                let (path, name) = (x.source.clone(), x.name.clone());
                l.folders.add(Arc::new(Folder { path, name, listing: OnceLock::new() }));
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
fn collect(folder: Arc<Folder>, found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    // nobody else has it any more, and paths can have thousands of levels
    let mut open = vec![folder];
    while let Some(folder) = open.pop() {
        let Some(listing) = Arc::into_inner(folder).and_then(|f| f.listing.into_inner()) else { continue };
        skipped.add_each(listing.problems);
        found.add_each(listing.entries);
        open.add_each(listing.folders.into_iter().rev());
    }
}

/// Lists files and folders below the inputs. `on_found` is told everything at once; the scan is cancelled when it returns
/// false.
pub fn scan(
    inputs: &[Input], exclude: &[String], pool: &Pool, on_found: &(dyn Fn(&Found) -> bool + Sync),
) -> Res<(Vec<Found>, Vec<Skipped>)> {
    let (mut found, mut skipped) = (Vec::new(), Vec::new());
    let scan = Scan { exclude, on_found: Mutex::new(on_found), cancelled: AtomicBool::new(false) };
    for input in inputs {
        // "folder\" and "folder" mean the same
        let source: PathBuf = input.source.components().collect();
        let facts = match facts_of(&source) {
            Ok(facts) => facts,
            Err(reason) => {
                skipped.push(Skipped { reason, path: source });
                continue;
            }
        };
        let mut name = input.archive_path.clone();
        if name.is_empty() {
            let full = std::path::absolute(&source).unwrap_or_default();
            name = archive_name(full.file_name().unwrap_or_default());
        }
        name = name.replace('\\', "/");
        name.truncate(name.trim_end_matches('/').len());
        let f = Found::new(source.clone(), name.clone(), &facts);
        if !name.is_empty() {
            scan.note(&f);
            found.push(f);
        }
        if facts.go_inside && !scan.cancelled.load(Ordering::Relaxed) {
            let root = Arc::new(Folder { path: source, name, listing: OnceLock::new() });
            {
                let agenda = Agenda::new(pool);
                agenda.run(1, usize::MAX, |_| list(&scan, root.clone(), &agenda))?;
            }
            collect(root, &mut found, &mut skipped);
        }
        if scan.cancelled.load(Ordering::Relaxed) {
            return Err(Fault::Cancelled);
        }
    }
    Ok((found, skipped))
}
