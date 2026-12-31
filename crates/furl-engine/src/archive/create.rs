//! Creating and changing archives: which files go in, under which names, and what happens to those that are there already.
use core::sync::atomic::Ordering;
use std::collections::hash_map::Entry as Place;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::attributes::is_link;
use super::container::{Container, SIGNATURE};
use super::contents::{Family, thread_count};
use super::index::{Item, group_at, path_is_plain};
use super::inside::as_heard;
use super::io::{self, Agreed, Copies, File, Found, Original, Outward, Scanned, There};
use super::other;
use super::program;
use super::progress::{Status, reporting};
use super::writer::Writer;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, attempt};
use crate::base::{Fault, Res, trace};
use crate::*;

/// Names are unique as they have to be on the disk, on Windows without regard to case. What has been given twice goes in once. Other files of the same
/// name get a number, with which they do not replace anything either: `old` are the paths, in lower case, that are in use
/// in the archive they come to. Returns the names that these have wanted, by the ones they have got.
pub fn make_unique(found: &mut Vec<Found>, old: &HashSet<String>) -> HashMap<String, String> {
    // folders keep their names, for the sake of what is in them
    let mut owner: HashMap<String, usize> = HashMap::new();
    for folders in [true, false] {
        for (i, f) in found.iter().enumerate().filter(|(_, f)| f.folder == folders) {
            owner.make_room();
            owner.entry(io::key_of(&f.name)).or_insert(i);
        }
    }
    let mut renamed = HashMap::new();
    if owner.len() == found.len() {
        return renamed;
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
                && let Place::Vacant(x) = owner.entry(key.clone())
            {
                x.insert(i);
                renamed.make_room();
                renamed.insert(key, core::mem::replace(&mut found[i].name, name));
                break;
            }
        }
    }
    let mut gone = gone.into_iter();
    found.retain(|_| !gone.next().unwrap());
    renamed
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
#[derive(Default)]
pub struct Going {
    /// Files or folders, these with everything below them.
    removed: Family,
    /// What has to be a folder.
    folders: Family,
    /// Files, exactly as they are called: for Windows "a.txt" and "A.txt" are one name, but an archive can have both.
    alone: HashSet<String>,
    /// What new files take the place of, as the system compares names, or exactly. A file only replaces a file.
    by_files: Names,
    /// And a folder only a folder: what was a file with its name stays as well.
    by_folders: Names,
}
#[derive(Default)]
struct Names {
    alike: HashSet<String>,
    same: HashSet<String>,
}
impl Going {
    /// `items`: what is in the archive. `names`: all there are in an archive of another kind, where they may differ in case or from the
    /// paths. Then a new file replaces the one with exactly its name, or else the one whose path is the same for Windows.
    pub fn new(request: &UpdateRequest, found: &[Found], items: &[Item], names: &HashSet<String>) -> Self {
        let mut going = Self::default();
        let asked: HashSet<&str> = request.remove.iter().map(String::as_str).collect();
        for x in items.iter().filter(|x| !x.folder && asked.contains(&x.path[..])) {
            going.alone.make_room();
            going.alone.insert(x.path.clone());
        }
        for p in request.remove.iter().filter(|p| !going.alone.contains(*p)) {
            match p.strip_suffix('/') {
                Some(folder) => going.folders.add(folder),
                None => going.removed.add(p),
            }
        }
        for f in found {
            let by = if f.folder { &mut going.by_folders } else { &mut going.by_files };
            let (to, name) = match names.contains(&f.name) {
                true => (&mut by.same, f.name.clone()),
                false => (&mut by.alike, io::key_of(&f.name)), // but not what is below
            };
            to.make_room();
            to.insert(name);
        }
        going
    }
    /// `name`: as it stands in the archive, see `Originals`.
    pub fn takes(&self, folder: bool, path: &str, name: &str) -> bool {
        let by = if folder { &self.by_folders } else { &self.by_files };
        if by.same.contains(name) || (!folder && self.alone.contains(path)) {
            return true;
        }
        let key = io::key_of(path);
        by.alike.contains(&key) || self.removed.has(&key) || self.folders.has_in_folders(&key, folder)
    }
}

/// Lists what is to be packed. If somebody wants to be asked about links that lead out of it, this is where that happens: before anything is written, and with all of them at once. Behind them there
/// can be links to other places again. Whoever has agreed to the first ones has not heard of these, so they are asked about as well, however deep they lie: that makes two questions at most, unless somebody
/// changes where links lead while people think about the answer.
///
/// They take their time for that, and meanwhile a link can lead elsewhere, or take the place of a file or folder. So no list from before a question is used after it.
pub fn look_around(
    inputs: &[Input], options: &CreateOptions, copies: Option<&Copies>, pool: &Pool, status: &Status, stop: &StopToken,
) -> Res<Scanned> {
    let _span = trace::span("(scan)");
    let scan = |outward: Outward<'_>| {
        status.bytes_total.store(0, Ordering::Relaxed);
        status.files_total.store(0, Ordering::Relaxed);
        io::scan(inputs, &options.exclude, outward, copies, pool, &|f| {
            status.found(f);
            !stop.stopped()
        })
    };
    let ask = match &options.links_outside {
        LinksOutside::Follow => return scan(Outward::Follow),
        LinksOutside::LeaveOut => return scan(Outward::LeaveOut),
        LinksOutside::Ask(ask) => ask,
    };
    // Not simply without them: what is out of reach at the moment is not among those that people are shown, so their answer says nothing about it.
    let mut agreed = Agreed::default();
    let mut more = false;
    loop {
        // once somebody has agreed, everything is listed as if nobody had been asked: then the archive is the same as well
        let all = scan(if more { Outward::Follow } else { Outward::Agreed(&agreed) })?;
        let links = all.ways_out(&agreed.places, &options.exclude);
        if links.is_empty() {
            return Ok(all);
        }
        match stop.while_asked(|| ask(&links, more)) {
            AboutLinks::Follow => agreed.places.add(all.places_outside()),
            AboutLinks::LeaveOut => {
                all.refuse(&mut agreed, &options.exclude);
                drop(all);
                let rest = scan(Outward::Agreed(&agreed))?;
                return Ok(Scanned { refused: agreed.names, ..rest });
            }
            AboutLinks::Abort => return Err(Fault::Cancelled),
        }
        more = true;
    }
}

/// Asks the files themselves what they are like now: one that was written through another of its names, or that somebody still has open to write, looks in its folder as it was before.
/// `only_if_quick`: not over a network, for whoever reads all of them anyway.
pub fn look_again(found: &mut [Found], only_if_quick: bool, pool: &Pool, status: &Status, stop: &StopToken) -> Res {
    let _span = trace::span("(look again)");
    let bytes = |all: &[Found]| all.iter().map(|f| f.size).fold(0, u64::wrapping_add);
    let mut parts: Vec<&mut [Found]> = heap::gather(found.chunks_mut(128));
    pool.each_of(&mut parts, Priority::Normal, |_, part| {
        if stop.stopped() {
            return Err(Fault::Cancelled);
        }
        let before = bytes(part);
        if only_if_quick {
            io::refresh_if_quick(part.iter_mut())
        } else {
            io::refresh(part.iter_mut())
        }
        status.bytes_total.fetch_add(bytes(part).wrapping_sub(before), Ordering::Relaxed);
        Ok(())
    })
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

/// Leaves out the archive itself, whatever it is called where it was found: links can lead to it, and a file can have several names. `stays`: it is changed where it lies, so all of its names lead to it
/// afterwards. A new one only takes the place of the old one: what other names of that one lead to is a file like any other.
pub fn leave_out_itself(found: &mut Vec<Found>, target: &Path, stays: bool) {
    // if it is not on this PC, a file here that has the same path is another one
    if io::is_elsewhere(target) {
        return;
    }
    let (Some(own), Ok(facts)) = (io::identity(target), io::facts_of(target)) else { return }; // there is none so far
    let leaf = |path: &Path| io::key_of(&path.file_name().unwrap_or_default().to_string_lossy());
    let own_name = leaf(target);
    // To look at every file takes long, and few have the same name or size. Only of a file with several names, folders can tell an older size.
    let any = stays && io::has_other_names(target);
    let may_be = |f: &Found| any || f.size == facts.size || leaf(&f.source) == own_name;
    // a link is what gives way to a new archive, not the file that it leads to
    let is_a_link = std::fs::symlink_metadata(target).is_ok_and(|m| m.is_symlink());
    let place = |path: &Path| {
        let path = std::path::absolute(path).ok()?;
        let real = |path: &Path| std::fs::canonicalize(path).ok();
        if is_a_link { Some(real(path.parent()?)?.join(leaf(&path))) } else { real(&path) }
    };
    let own_place = place(target);
    let gives_way = |f: &Found| own_place.is_some() && place(&f.source) == own_place;
    let is_it = |f: &Found| match is_link(f.attributes) {
        // It goes into the archive as a link, and so does one that leads to the archive.
        true => !stays && is_a_link && gives_way(f),
        false => io::identity(&f.source).as_ref() == Some(&own) && (stays || gives_way(f)),
    };
    found.retain(|f| f.folder || !may_be(f) || !is_it(f));
}

/// Whether an existing archive is one of Furl's own.
fn is_own(path: &Path) -> Res<bool> {
    let mut head = [0; SIGNATURE.len()];
    let file = File::open(path)?;
    let n = file.read_at(0, &mut head).map_err(io::nothing_was_changed)?;
    let behind = || program::archive_behind(&file).map_err(io::nothing_was_changed);
    Ok(head[..n] == SIGNATURE || behind()?.is_some_and(|b| b.own))
}

/// An archive has one password for all that is in it, or none. Nobody must believe that something is locked which is not, so whoever wants that for what is `added` to one without is told.
pub fn refuse_password(old: &Container, options: &CreateOptions, added: bool) -> Res {
    if !added || options.password.is_empty() || old.header.encrypted {
        return Ok(());
    }
    let detail = "This archive isn't encrypted. Furl didn't add any files. Create a new archive with a password or add the files without encryption.";
    Err(Error::new(Errc::InvalidArgument, detail, old.file.path()).into())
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
            let detail = "Furl can open this format but can't create it.";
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
        let there = match request {
            Some(_) => There::IsStill(Original::hold(target)?),
            None if options.keep_existing => There::Stays,
            None if options.only_new => There::IsStill(Original::default()),
            None => There::Goes,
        };
        let pool = Pool::new(thread_count(options.threads))?;
        let Scanned { mut found, missed, outside, .. } = look_around(inputs, options, None, &pool, status, stop)?;
        let mut stats = Stats { links_outside: outside, ..Default::default() };
        stats.skipped = heap::gather(missed.into_iter().map(|(s, _)| s));
        // ... and what other systems have written to the disk under names that open() would refuse is left out
        leave_out_names(&mut found, &mut stats.skipped);
        self.complain(&stats.skipped)?;
        leave_out_itself(&mut found, target, false);
        if io::LISTINGS_LAG {
            look_again(&mut found, true, &pool, status, stop)?;
        }
        status.phase(Phase::Compressing);
        let own = if request.is_some() { is_own(target)? } else { kind.is_own() };
        if !own {
            return self.write_other(found, &pool, stats, kind, there);
        }

        let old = match request {
            Some(_) => Some(Container::open(target, &options.password, &StopToken::new())?),
            None => None,
        };
        if let Some(old) = &old {
            // A moment ago it did not say so, or nobody could read it. Only the latest version would be left.
            if old.book.is_some() {
                return Err(io::changed_meanwhile(target).into());
            }
            refuse_password(old, options, !inputs.is_empty())?;
        }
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
            let mut items: Vec<Item> = core::mem::take(&mut old.index.items);
            let going = Going::new(request, &found, &items, &HashSet::new());
            items.retain(|i| !going.takes(i.folder, &i.path, &i.path));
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
            // the old archive is closed here: not every disk can replace a file that is open
        }
        let known = stats.skipped.len();
        let items = w.add(found, |s, _| stats.skipped.add(s))?;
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
        (stats.bytes_packed, stats.archive) = w.finish(items, there, options)?;
        stats.seconds = status.seconds();
        stats.memory_fails = status.memory_fails.load(Ordering::Relaxed);
        Ok(stats)
    }

    /// The same for archives of other kinds.
    fn write_other(
        &self, mut found: Vec<Found>, pool: &Pool, mut stats: Stats, kind: Format, there: There,
    ) -> Res<Stats> {
        let Self { target, options, status, stop, request } = *self;
        let mut format = kind;
        // of the old archive: as they stand there; in lower case
        let (mut names, mut used) = (HashSet::new(), HashSet::new());
        let mut asked: Vec<Item> = Vec::new();
        if let Some(request) = request {
            let old = other::open_to_change(target, &options.password, stop)?;
            let (list, info) = (&old.list, &old.list.info);
            if info.more_behind {
                return Err(Error::new(Errc::Unsupported, other::EXTRA_DATA, target).into());
            }
            if !info.can_change {
                let detail = format!("This type of {} archive is read-only.", info.format_name);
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
            let remove: HashSet<&str> = request.remove.iter().map(String::as_str).collect();
            asked = heap::gather(list.items.iter().filter(|x| remove.contains(&x.path[..])).cloned());
            status.bytes_total.fetch_add(info.bytes_unpacked, Ordering::Relaxed);
        }
        make_unique(&mut found, &used);
        let (mut replacing, mut going) = (HashSet::new(), None);
        if let Some(request) = request {
            replacing = leave_out_unreadable(&mut found, &used, pool, &mut stats.skipped)?;
            going = Some(Going::new(request, &found, &asked, &names));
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
            there,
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
            memory_fails: status.memory_fails.load(Ordering::Relaxed),
            skipped: w.skipped,
            links_outside: stats.links_outside,
            archive: w.archive,
            ..Default::default()
        })
    }
}

fn write_archive(
    target: &Path, inputs: &[Input], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
    request: Option<&UpdateRequest>,
) -> Result<Stats> {
    let status = Status::new(Phase::Scanning, stop);
    let work = Work { target, options, status: &status, stop, request };
    let done = reporting(&status, progress, || attempt(|| work.run(inputs)));
    done.map_err(|e| as_heard(e.into_error(target), target))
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
    if io::is_elsewhere(archive) || super::versions::keeps_versions(archive) == Some(true) {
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
        let item = |path: &str, folder| Item { path: path.into(), folder, ..Default::default() };
        let items = [item("Docs", true), item("x/y.txt", false), item("X/Y.txt", false)];
        let going = Going::new(&request, &new, &items, &names);
        for (path, takes) in [
            ("Docs", true),
            ("Docs/a/b", true),
            ("DOCS/a/b", !io::CASE_MATTERS),
            ("docs2", false),
            ("x/y.txt", true),
            ("X/Y.txt", false), // another file, although Windows would call it the same
            ("new/A.txt", true),
            ("new/a.txt", !io::CASE_MATTERS),
            ("new/A.txt/z", false),
            ("Exact", true),
            ("exact", false),
            ("a", false),
        ] {
            assert_eq!(going.takes(path == "Docs", path, path), takes, "{path}");
        }
        for path in ["new/A.txt", "Exact"] {
            assert!(!going.takes(true, path, path), "{path}: a file does not take the place of a folder");
        }
        // a file and a folder with the same name
        let items = [item("notes", false), item("notes", true), item("notes/child", false)];
        for (asked, goes) in [("notes", [true, false, false]), ("notes/", [false, true, true])] {
            let request = UpdateRequest { remove: vec![asked.into()], ..Default::default() };
            let going = Going::new(&request, &[], &items, &HashSet::new());
            assert_eq!(items.each_ref().map(|x| going.takes(x.folder, &x.path, &x.path)), goes, "{asked}");
        }
    }
}
