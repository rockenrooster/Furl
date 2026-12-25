//! Creating and changing archives: which files go in, under which names, and what happens to those that are there already.
use core::sync::atomic::Ordering;
use std::collections::hash_map::Entry as Place;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::container::{Container, SIGNATURE};
use super::contents::thread_count;
use super::index::{Item, group_at, path_is_plain};
use super::io::{self, File, Found};
use super::other;
use super::program;
use super::progress::{Status, reporting};
use super::writer::Writer;
use crate::base::heap::{self, RoomyTable};
use crate::base::pool::{Pool, Priority, attempt};
use crate::base::{Res, trace};
use crate::*;

/// Names are unique as they have to be on the disk, on Windows without regard to case. What has been given twice goes in once. Other files of the same
/// name get a number, with which they do not replace anything either: `old` are the paths, in lower case, that are in use
/// in the archive they come to.
pub fn make_unique(found: &mut Vec<Found>, old: &HashSet<String>) {
    // folders keep their names, for the sake of what is in them
    let mut owner: HashMap<String, usize> = HashMap::new();
    for folders in [true, false] {
        for (i, f) in found.iter().enumerate().filter(|(_, f)| f.folder == folders) {
            owner.make_room();
            owner.entry(io::key_of(&f.name)).or_insert(i);
        }
    }
    if owner.len() == found.len() {
        return;
    }
    let native = |f: &Found| io::name_for(&f.source);
    let native_lower = |f: &Found| io::without_case(native(f));
    let is_same = |a: &Found, b: &Found| {
        native(a) == native(b) || (native_lower(a) == native_lower(b) && io::same_file(&a.source, &b.source))
    };
    let mut seen: HashMap<(String, io::Name), usize> = HashMap::new(); // files whose name others want as well
    let mut next: HashMap<String, u32> = HashMap::new(); // number to try for such a name
    let mut gone = heap::filled(false, found.len());
    for i in 0..found.len() {
        let key = io::key_of(&found[i].name);
        let first = owner[&key];
        if first == i {
            continue;
        }
        if found[i].folder {
            gone[i] = true;
            continue;
        }
        seen.make_room();
        next.make_room();
        let known = match seen.entry((key.clone(), native_lower(&found[i]))) {
            Place::Occupied(x) => Some(*x.get()),
            Place::Vacant(x) => {
                x.insert(i);
                None
            }
        };
        if is_same(&found[first], &found[i]) || known.is_some_and(|k| is_same(&found[k], &found[i])) {
            gone[i] = true;
            continue;
        }
        let number = next.entry(key).or_insert(2);
        loop {
            let name = io::numbered(&found[i].name, *number);
            *number += 1;
            let key = io::key_of(&name);
            owner.make_room();
            if !old.contains(&key)
                && let Place::Vacant(x) = owner.entry(key)
            {
                x.insert(i);
                found[i].name = name;
                break;
            }
        }
    }
    let mut gone = gone.into_iter();
    found.retain(|_| !gone.next().unwrap());
}

/// The old version of a file stays if the new one cannot be read, for example because another program has it open: such
/// files are left out. Returns the others that replace something.
fn leave_out_unreadable(
    found: &mut Vec<Found>, names: &HashSet<String>, pool: &Pool, skipped: &mut Vec<Skipped>,
) -> Res<HashSet<PathBuf>> {
    let mut problems: Vec<Option<Error>> = heap::filled(None, found.len());
    let replaces = heap::gather(found.iter().map(|f| !f.folder && names.contains(&io::key_of(&f.name))));
    pool.each_of(&mut problems, Priority::Normal, |i, problem| {
        if replaces[i] {
            *problem = found[i].open().err();
        }
        Ok(())
    })?;
    let mut replacing = HashSet::new();
    let mut state = problems.into_iter().zip(replaces);
    found.retain(|f| {
        let (problem, replaces) = state.next().unwrap();
        if let Some(reason) = problem {
            skipped.push(Skipped { path: f.source.clone(), reason });
            return false;
        }
        if replaces {
            replacing.make_room();
            replacing.insert(f.source.clone());
        }
        true
    });
    Ok(replacing)
}

/// Tells what an update takes out of an archive: what it is asked to remove, with everything below it, and what new files
/// replace.
pub struct Going {
    /// In lower case, and whether what is below goes as well.
    gone: HashMap<String, bool>,
    /// Of what goes with everything below it: paths can have thousands of levels.
    lengths: BTreeSet<usize>,
    same: HashSet<String>,
}
impl Going {
    /// `names`: all there are in an archive of another kind, where they may differ in case or from the paths. Then a new file
    /// replaces the one with exactly its name, or else the one whose path is the same for Windows.
    pub fn new(request: &UpdateRequest, found: &[Found], names: &HashSet<String>) -> Self {
        let mut gone: HashMap<String, bool> = request.remove.iter().map(|p| (io::key_of(p), true)).collect();
        let lengths = gone.keys().map(String::len).collect();
        let mut same = HashSet::new();
        for f in found {
            if names.contains(&f.name) {
                same.make_room();
                same.insert(f.name.clone());
            } else {
                gone.make_room();
                gone.entry(io::key_of(&f.name)).or_insert(false); // but not what is below
            }
        }
        Self { gone, lengths, same }
    }
    /// `name`: as it stands in the archive, see `Originals`.
    pub fn takes(&self, path: &str, name: &str) -> bool {
        if self.same.contains(name) {
            return true;
        }
        let p = io::key_of(path);
        self.gone.contains_key(&p)
            || self
                .lengths
                .iter()
                .any(|&n| p.as_bytes().get(n) == Some(&b'/') && self.gone.get(&p[..n]).is_some_and(|below| *below))
    }
}

/// Leaves out what has a name that the archive cannot hold.
pub fn leave_out_names(found: &mut Vec<Found>, skipped: &mut Vec<Skipped>) {
    found.retain(|f| {
        let fits = path_is_plain(&f.name);
        if !fits {
            let reason = Error::new(Errc::InvalidArgument, "This name cannot be used in an archive.", &f.source);
            skipped.push(Skipped { path: f.source.clone(), reason });
        }
        fits
    });
}

/// Whether an existing archive is one of Furl's own.
fn is_own(path: &Path) -> Res<bool> {
    let mut head = [0; SIGNATURE.len()];
    let file = File::open(path)?;
    let n = file.read_at(0, &mut head)?;
    Ok(head[..n] == SIGNATURE || program::archive_behind(&file)?.is_some_and(|b| b.own))
}

/// What a new archive becomes; `Format::Other` if its name promises something that nobody here can make.
pub fn kind_of_new(target: &Path, options: &CreateOptions) -> Format {
    options.format.or_else(|| format_of(target)).unwrap_or_else(|| {
        let name = target.file_name().unwrap_or_default().to_string_lossy();
        if is_archive_name(&name) { Format::Other } else { Format::Furl }
    })
}

struct Work<'a> {
    target: &'a Path,
    options: &'a CreateOptions,
    status: &'a Status,
    stop: &'a StopToken,
    request: Option<&'a UpdateRequest>,
}
impl Work<'_> {
    /// Fails on the first file that was skipped, if the caller wants that.
    fn complain(&self, skipped: &[Skipped]) -> Res {
        match skipped.first() {
            Some(first) if !self.options.skip_unreadable => Err(first.reason.clone().into()),
            _ => Ok(()),
        }
    }

    fn run(&self, inputs: &[Input]) -> Res<Stats> {
        let Self { target, options, status, stop, request } = *self;
        let kind = if request.is_some() { Format::Furl } else { kind_of_new(target, options) };
        if find_format(kind).is_none() {
            let detail = "Archives of this kind can be opened, but not made.";
            return Err(Error::new(Errc::Unsupported, detail, target).into());
        }
        // whoever chooses a name is told that it does not work ...
        for input in inputs {
            let name = input.archive_path.replace('\\', "/");
            let name = name.trim_end_matches('/');
            if !name.is_empty() && !path_is_plain(name) {
                let detail = "This name cannot be used in an archive.";
                return Err(Error::new(Errc::InvalidArgument, detail, &input.source).into());
            }
        }
        let pool = Pool::new(thread_count(options.threads))?;
        let mut stats = Stats::default();
        let (mut found, skipped) = {
            let _span = trace::span("(scan)");
            io::scan(inputs, &options.exclude, &pool, &|f| {
                status.bytes_total.fetch_add(f.size, Ordering::Relaxed);
                status.files_total.fetch_add(u32::from(!f.folder), Ordering::Relaxed);
                !stop.stopped()
            })?
        };
        stats.skipped = skipped;
        // ... and what other systems have written to the disk under names that open() would refuse is left out
        leave_out_names(&mut found, &mut stats.skipped);
        self.complain(&stats.skipped)?;
        // never swallow the archive itself
        let leaf = |p: &Path| io::key_of(&p.file_name().unwrap_or_default().to_string_lossy());
        let own_name = leaf(target);
        found.retain(|f| f.folder || leaf(&f.source) != own_name || !io::same_file(&f.source, target));
        status.phase(Phase::Compressing);
        let own = if request.is_some() { is_own(target)? } else { kind.is_own() };
        if !own {
            return self.write_other(found, &pool, stats, kind);
        }

        let old = match request {
            Some(_) => Some(Container::open(target, &options.password, &StopToken::new())?),
            None => None,
        };
        // names, and files whose old version is to go
        let (mut used, mut replacing) = (HashSet::new(), HashSet::new());
        if let Some(old) = &old {
            for i in &old.index.items {
                used.make_room();
                used.insert(io::key_of(&i.path));
            }
        }
        make_unique(&mut found, &used);
        if request.is_some() {
            replacing = leave_out_unreadable(&mut found, &used, &pool, &mut stats.skipped)?;
        }
        let front = match &old {
            Some(old) if old.start != 0 => program::old_front(&old.file, old.start)?,
            None if kind == Format::SelfExtracting => {
                let open = options.open_after.replace('\\', "/");
                // it will be on Windows that somebody looks for it
                let there = found.iter().find(|f| !f.folder && io::lower(&f.name) == io::lower(&open));
                if there.is_none() && !open.is_empty() {
                    let detail = format!("\"{open}\" is not among the files, so it cannot be opened afterwards.");
                    return Err(Error::new(Errc::InvalidArgument, detail, target).into());
                }
                program::new_front(&program::Settings { open: there.map_or(String::new(), |f| f.name.clone()) })?
            }
            _ => Vec::new(),
        };
        let mut w = Writer::new(target, options, status, &pool, stop, old.as_ref().map(|c| &c.header), &front)?;
        drop(front);
        w.index.level = options.level;
        w.index.created = io::now();
        w.index.comment = options.comment.clone();
        if let (Some(mut old), Some(request)) = (old, request) {
            w.index.created = old.index.created;
            w.index.comment = match &request.comment {
                Some(comment) => comment.clone(),
                None => core::mem::take(&mut old.index.comment),
            };
            let going = Going::new(request, &found, &HashSet::new());
            let mut items: Vec<Item> = core::mem::take(&mut old.index.items);
            items.retain(|i| !going.takes(&i.path, &i.path));
            // groups and files are both in the order of the stream
            let groups = &old.index.groups;
            let mut rest = items.iter().filter(|i| !i.folder && i.size != 0).peekable();
            let mut needed = heap::gather(groups.iter().map(|g| {
                while rest.next_if(|i| i.start + i.size <= g.start).is_some() {}
                rest.peek().is_some_and(|i| i.start < g.end())
            }));
            // from the last one on, because those that others copy from come before them
            for (i, g) in groups.iter().enumerate().rev() {
                if needed[i] {
                    g.far_copies().for_each(|c| needed[group_at(groups, g.source_of(c)).unwrap()] = true);
                }
            }
            // what nobody needs any more stays behind
            for (g, _) in groups.iter().zip(needed).filter(|(_, needed)| *needed) {
                w.keep(&old, g)?;
            }
            w.index.items = items;
            // the old archive must be closed before it can be replaced, which happens here
        }
        let known = stats.skipped.len();
        let items = w.add(found, &mut stats.skipped)?;
        // Reading has failed halfway, and the old version is not in the new archive any more: so everything stays as it was.
        if let Some(lost) = stats.skipped[known..].iter().find(|s| replacing.contains(&s.path)) {
            return Err(lost.reason.clone().into());
        }
        self.complain(&stats.skipped)?;
        for i in &w.index.items {
            stats.files += u32::from(!i.folder);
            stats.folders += u32::from(i.folder);
            stats.bytes_in += i.size;
        }
        (stats.bytes_packed, stats.archive) = w.finish(items)?;
        stats.seconds = status.seconds();
        Ok(stats)
    }

    /// The same for archives of other kinds.
    fn write_other(&self, mut found: Vec<Found>, pool: &Pool, mut stats: Stats, kind: Format) -> Res<Stats> {
        let Self { target, options, status, stop, request } = *self;
        let mut format = kind;
        // of the old archive: as they stand there; in lower case
        let (mut names, mut used) = (HashSet::new(), HashSet::new());
        if request.is_some() {
            let old = other::open(target, &options.password, stop)?;
            let (list, info) = (&old.list, &old.list.info);
            if !info.can_change {
                let detail = format!("{} archives like this one can only be read.", info.format_name);
                return Err(Error::new(Errc::Unsupported, detail, target).into());
            }
            format = info.format;
            for (item, name) in list.items.iter().zip(&old.kind.originals().names) {
                names.make_room();
                names.insert(if name.is_empty() { item.path.clone() } else { name.clone() });
                for name in [&item.path, name] {
                    used.make_room();
                    used.insert(io::key_of(name));
                }
            }
            status.bytes_total.fetch_add(info.bytes_unpacked, Ordering::Relaxed);
        }
        make_unique(&mut found, &used);
        let (mut replacing, mut going) = (HashSet::new(), None);
        if let Some(request) = request {
            replacing = leave_out_unreadable(&mut found, &used, pool, &mut stats.skipped)?;
            going = Some(Going::new(request, &found, &names));
        }
        self.complain(&stats.skipped)?;
        // Nobody must believe that something is locked which is not.
        if let Some(info) = find_format(format)
            && !options.password.is_empty()
            && !info.passwords
        {
            let what = "archives cannot be protected with a password. Furl, ZIP and 7z archives can.";
            return Err(Error::new(Errc::InvalidArgument, format!("{} {what}", info.name), target).into());
        }
        let w = other::write(other::Task {
            target,
            format,
            options,
            found,
            update: going,
            replacing,
            comment: request.and_then(|r| r.comment.clone()),
            pool,
            status,
            stop,
            skipped: Mutex::new(stats.skipped),
        })?;
        Ok(Stats {
            files: w.files,
            folders: w.folders,
            bytes_in: w.bytes_in,
            bytes_packed: w.size,
            seconds: status.seconds(),
            skipped: w.skipped,
            archive: w.archive,
            version: None,
        })
    }
}

fn write_archive(
    target: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
    request: Option<&UpdateRequest>,
) -> Result<Stats> {
    let status = Status::new(Phase::Scanning);
    let work = Work { target, options, status: &status, stop, request };
    reporting(&status, progress, || attempt(|| work.run(inputs))).map_err(|e| e.into_error(target))
}

/// Makes an archive. An existing file is replaced when the new one is complete.
pub fn create(
    archive: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<Stats> {
    if inputs.is_empty() {
        return Err(Error::new(Errc::InvalidArgument, "There is nothing to add.", ""));
    }
    write_archive(archive, inputs, options, progress, stop, None)
}

/// Changes an archive: see `UpdateRequest`. Of `options` the password must be the archive's own, the format does not
/// matter. If the archive keeps versions, this makes another one, and nothing is lost.
pub fn update(
    archive: &Path, request: &UpdateRequest, options: &CreateOptions, progress: Option<ProgressFn<'_>>,
    stop: &StopToken,
) -> Result<Stats> {
    if super::versions::keeps_versions(archive) == Some(true) {
        return super::versions::change(archive, request, options, progress, stop);
    }
    write_archive(archive, &request.add, options, progress, stop, Some(request))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(name: &str, source: &str, folder: bool) -> Found {
        Found { name: name.into(), source: source.into(), folder, ..Default::default() }
    }

    #[test]
    fn names_become_unique() {
        let mut all = vec![
            found("a/x.txt", "1/x.txt", false),
            found("A/X.txt", "2/X.txt", false),
            found("a/x.txt", "1/x.txt", false),
            found("a/x.txt", "4/x.txt", false),
            found("a", "1", true),
            found("A", "2", true),
            found("a", "3/a", false),
            found("a/x (2).txt", "3/x (2).txt", false),
            found("A/X.txt", "2/X.txt", false),
            found("b", "b", false),
        ];
        make_unique(&mut all, &HashSet::from(["a/x (3).txt".to_string()]));
        let names: Vec<&str> = all.iter().map(|f| &f.name[..]).collect();
        if io::CASE_MATTERS {
            assert_eq!(names, ["a/x.txt", "A/X.txt", "a/x (4).txt", "a", "A", "a (2)", "a/x (2).txt", "b"]);
        } else {
            assert_eq!(names, ["a/x.txt", "A/X (4).txt", "a/x (5).txt", "a", "a (2)", "a/x (2).txt", "b"]);
        }
    }

    #[test]
    fn what_an_update_takes_out() {
        let request = UpdateRequest { remove: vec!["Docs".into(), "x/y.txt".into()], ..Default::default() };
        let new = [found("new/A.txt", "", false), found("Exact", "", false)];
        let names = HashSet::from(["Exact".to_string(), "exact".to_string()]);
        let going = Going::new(&request, &new, &names);
        for (path, takes) in [
            ("Docs", true),
            ("Docs/a/b", true),
            ("DOCS/a/b", !io::CASE_MATTERS),
            ("docs2", false),
            ("x/y.txt", true),
            ("x/y.txt/z", true),
            ("new/A.txt", true),
            ("new/a.txt", !io::CASE_MATTERS),
            ("new/A.txt/z", false),
            ("Exact", true),
            ("exact", false),
            ("a", false),
        ] {
            assert_eq!(going.takes(path, path), takes, "{path}");
        }
    }
}
