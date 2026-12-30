//! Creating and changing archives of other kinds.
use core::ffi::c_long;
use core::sync::atomic::Ordering;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use super::catalog::Belongs;
use super::library::{FILE, FOLDER, LINK, OK};
use super::pack::{Written as LibraryArchive, can_make};
use super::reader::password_strings;
use super::seven_zip_writer::SevenZipWriter;
use super::tar_writer::TarWriter;
use super::zip::ZipDirectory;
use super::zip_writer::ZipWriter;
use super::{Other, Receiver, open_to_change};
use crate::archive::attributes::{self, ARCHIVE, HAS_MODE, HIDDEN, READ_ONLY, SYSTEM, is_link, mode_of};
use crate::archive::contents::{Contents, Kind, Listing};
use crate::archive::create::Going;
use crate::archive::io::{self, File, Found, NewFile, There};
use crate::archive::progress::Status;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::{Pool, Priority, lock};
use crate::base::system::{Mode, to_wide};
use crate::base::{Fault, Res};
use crate::{CreateOptions, Errc, Error, Format, Level, Phase, Skipped, StopToken};

/// What an entry is before its content follows.
pub struct New<'a> {
    pub name: &'a str,
    pub folder: bool,
    /// Must be what follows with `put()`.
    pub size: u64,
    pub modified: u64,
    /// See `Originals`.
    pub attributes: u32,
}
/// What writes an archive of another kind from front to back, one file after the other.
pub trait Writer: Send {
    fn begin(&mut self, new: &New) -> Res;
    fn put(&mut self, data: &[u8]) -> Res;
    fn end(&mut self) -> Res;
    /// Returns the size of the archive.
    fn finish(&mut self) -> Res<u64>;
}

/// The rights that an entry gets where files have some.
pub fn mode_for(new: &New) -> u32 {
    let mode = mode_of(new.attributes).unwrap_or(match (new.folder, new.attributes & READ_ONLY != 0) {
        (true, _) => 0o755,
        (_, true) => 0o444,
        _ => 0o644,
    });
    mode & 0o7777
}
/// Seconds since 1970, and billionths of one. None if nobody knows.
pub fn unix_time(modified: u64) -> Option<(i64, u32)> {
    const UNTIL_1970: i64 = 11_644_473_600; // seconds since 1601
    let (seconds, parts) = ((modified / 10_000_000) as i64, (modified % 10_000_000) as u32);
    (modified != 0).then_some((seconds - UNTIL_1970, parts * 100))
}

/// ZIP archives with a password, written by the system's library.
struct LibraryWriter<'a> {
    w: LibraryArchive,
    rest: Rest<'a>,
    /// Where the current entry leads, if it is a link: its header waits for that.
    link: Option<Vec<u8>>,
}
/// What becomes of what the library writes.
struct Rest<'a> {
    file: &'a File,
    status: &'a Status,
    stop: &'a StopToken,
    at: u64,
}
impl Rest<'_> {
    fn arrived(&mut self, data: &[u8]) -> Res {
        self.file.write_at(self.at, data)?;
        self.at += data.len() as u64;
        // there can be several at a time
        self.status.bytes_packed.fetch_add(data.len() as u64, Ordering::Relaxed);
        Ok(())
    }
}
impl<'a> LibraryWriter<'a> {
    fn new(file: &'a File, options: &CreateOptions, status: &'a Status, stop: &'a StopToken) -> Res<Self> {
        let mut w = LibraryArchive::new()?;
        let (lib, a) = (w.lib, w.a);
        let level = match options.level {
            Level::Balanced => 6,
            Level::Maximum | Level::Ultra => 9,
            _ => 1,
        };
        unsafe { (lib.write_set_format_zip)(a) };
        w.set("zip:hdrcharset=UTF-8");
        w.set(&format!("zip:compression-level={level}"));
        if options.level == Level::Store {
            w.set("zip:compression=store");
        }
        let password = password_strings(&options.password).swap_remove(0);
        if !w.set("zip:encryption=aes256") || unsafe { (lib.write_set_passphrase)(a, password.as_ptr().cast()) } != OK {
            let detail = "The system library can't encrypt ZIP archives.";
            return Err(Error::new(Errc::Unsupported, detail, "").into());
        }
        w.open(1 << 20)?;
        Ok(Self { w, rest: Rest { file, status, stop, at: 0 }, link: None })
    }
}
impl Writer for LibraryWriter<'_> {
    fn begin(&mut self, new: &New) -> Res {
        let lib = self.w.lib;
        unsafe {
            (lib.entry_free)(self.w.entry);
            self.w.entry = (lib.entry_new)();
            if self.w.entry.is_null() {
                return Err(Fault::NoMemory);
            }
            let e = self.w.entry;
            let name = if new.folder { format!("{}/", new.name) } else { new.name.into() };
            (lib.entry_copy_pathname_w)(e, to_wide(&name).as_ptr());
            (lib.entry_set_filetype)(e, if new.folder { FOLDER } else { FILE });
            (lib.entry_set_perm)(e, mode_for(new) as Mode);
            (lib.entry_set_size)(e, if new.folder { 0 } else { new.size as i64 });
            if let Some((seconds, parts)) = unix_time(new.modified) {
                (lib.entry_set_mtime)(e, seconds, parts as c_long);
            }
            if !io::HAS_MODES {
                (lib.entry_set_fflags)(e, (new.attributes & (READ_ONLY | HIDDEN | SYSTEM)).into(), 0);
            }
        }
        if is_link(new.attributes) {
            self.link = Some(Vec::new());
            return Ok(());
        }
        let Self { w, rest, .. } = self;
        w.begin(&mut |data| rest.arrived(data))
    }
    fn put(&mut self, data: &[u8]) -> Res {
        let Self { w, rest, link } = self;
        rest.status.bytes_done.fetch_add(data.len() as u64, Ordering::Relaxed);
        if let Some(to) = link {
            to.add_all(data);
            return Ok(());
        }
        let stop = rest.stop;
        w.put(data, stop, &mut |data| rest.arrived(data))
    }
    fn end(&mut self) -> Res {
        let Self { w, rest, link } = self;
        if let Some(to) = link.take() {
            // where it leads stands in the header
            let to = to_wide(&String::from_utf8_lossy(&to));
            unsafe {
                (w.lib.entry_set_filetype)(w.entry, LINK);
                (w.lib.entry_set_size)(w.entry, 0);
                (w.lib.entry_copy_symlink_w)(w.entry, to.as_ptr());
            }
            w.begin(&mut |data| rest.arrived(data))?;
        }
        w.end(&mut |data| rest.arrived(data))
    }
    fn finish(&mut self) -> Res<u64> {
        let Self { w, rest, .. } = self;
        w.finish(&mut |data| rest.arrived(data))?;
        Ok(rest.at)
    }
}

/// Adds files one after the other. Small ones are read ahead by many threads, since most of the time it takes to read one is
/// spent on opening it. What cannot be read is left out.
fn add_files(out: &mut dyn Writer, found: &[Found], task: &Task) -> Res {
    const SMALL: u64 = 4 << 20;
    const AHEAD: u64 = 64 << 20;
    const STEP: usize = 1 << 20;
    // others mean something else in archives
    let kept = |a: u32| {
        let mode = mode_of(a).map_or(0, |mode| HAS_MODE | mode << 16);
        a & (READ_ONLY | HIDDEN | SYSTEM | attributes::FOLDER | ARCHIVE) | mode
    };
    let Task { status, stop, .. } = *task;
    let leave_out = |f: &Found, reason: Error| {
        lock(&task.skipped).add(Skipped { path: f.source.clone(), reason });
        status.files_done.fetch_add(1, Ordering::Relaxed);
        status.bytes_done.fetch_add(f.size, Ordering::Relaxed);
    };
    let check = || if stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) };
    let mut buffer: Vec<u8> = Vec::new();
    let mut rest = found;
    while !rest.is_empty() {
        let mut bytes = 0;
        let n = rest
            .iter()
            .take(4096)
            .take_while(|f| {
                let room = bytes <= AHEAD;
                bytes += if f.size <= SMALL { f.size } else { 0 };
                room
            })
            .count();
        let some = rest.split_off(..n).unwrap();
        // None: to be read below, because it is large or has grown
        let mut ahead: Vec<Option<Result<Vec<u8>, Error>>> = heap::gather(some.iter().map(|_| None));
        task.pool.each_of(&mut ahead, Priority::Normal, |k, to| {
            let f = &some[k];
            if f.folder || f.size > SMALL || stop.stopped() {
                return Ok(());
            }
            let read = || {
                let mut data = heap::filled(0, f.size as usize + 1);
                let n = f.open()?.read_at(0, &mut data)?;
                data.truncate(n);
                Ok(data)
            };
            *to = Some(read()).filter(|r| r.as_ref().map_or(true, |data| data.len() as u64 <= f.size));
            Ok(())
        })?;
        for (f, ahead) in some.iter().zip(ahead) {
            check()?;
            let name = io::name_for_others(&f.name, !matches!(task.format, Format::Zip | Format::SevenZip));
            let (modified, attributes) = (f.modified, kept(f.attributes));
            let new = |size| New { name: &name, folder: f.folder, size, modified, attributes };
            let data = match ahead {
                Some(Err(e)) => {
                    leave_out(f, e);
                    continue;
                }
                Some(Ok(data)) => Some(data),
                None if f.folder => Some(Vec::new()),
                None => None,
            };
            if !f.folder {
                status.current(&f.name);
            }
            if let Some(data) = data {
                out.begin(&new(data.len() as u64))?;
                out.put(&data)?;
                status.bytes_read.fetch_add(data.len() as u64, Ordering::Relaxed);
            } else {
                // nobody else may change it while it is read: its size stands in front of its content
                let opened = File::open_still(&f.source).or_else(|_| f.open());
                let (file, size) = match opened.and_then(|f| f.size().map(|size| (f, size))) {
                    Ok(x) => x,
                    Err(e) => {
                        leave_out(f, e);
                        continue;
                    }
                };
                buffer.stretch(STEP, 0);
                out.begin(&new(size))?;
                let mut at = 0;
                while at < size {
                    check()?;
                    let want = (size - at).min(STEP as u64) as usize;
                    if file.read_at(at, &mut buffer[..want])? != want {
                        let detail = "The file changed while Furl was compressing it.";
                        return Err(Error::new(Errc::Io, detail, &f.source).into());
                    }
                    out.put(&buffer[..want])?;
                    at += want as u64;
                }
                status.bytes_read.fetch_add(size, Ordering::Relaxed);
            }
            out.end()?;
            if !f.folder {
                status.files_done.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
    Ok(())
}

/// The library encrypts with a single thread. So several of them write archives of their own, whose entries are then put
/// together.
fn add_encrypted(zip: &ZipWriter, task: &Task) -> Res {
    let (found, pool) = (&task.found, task.pool);
    let bytes: u64 = found.iter().map(|f| f.size).sum();
    let parts = (bytes >> 23).clamp(1, pool.size().min(found.len()) as u64);
    let mut borders = vec![0];
    let mut sum = 0;
    for (i, f) in found.iter().enumerate() {
        sum += f.size;
        if (borders.len() as u64) < parts && sum >= bytes * borders.len() as u64 / parts {
            borders.push(i + 1);
        }
    }
    borders.resize(parts as usize, found.len());
    borders.push(found.len());
    let mut files: Vec<Option<NewFile>> = (0..parts).map(|_| None).collect();
    pool.each_of(&mut files, Priority::Normal, |k, to| {
        let new = NewFile::new(task.target)?;
        let mut out = LibraryWriter::new(new.file(), task.options, task.status, task.stop)?;
        add_files(&mut out, &found[borders[k]..borders[k + 1]], task)?;
        out.finish()?;
        drop(out);
        *to = Some(new);
        Ok(())
    })?;
    for new in files.iter().flatten() {
        let directory = ZipDirectory::read(&**new.file()).ok_or(Fault::Damaged)?;
        for e in &directory.entries {
            zip.copy(new.file(), e, directory.record(e), false)?;
        }
    }
    Ok(())
}

/// What `write()` has to do.
pub struct Task<'a> {
    pub target: &'a Path,
    pub format: Format,
    pub options: &'a CreateOptions,
    pub found: Vec<Found>,
    pub update: Option<Going>,
    /// What is to become of an archive that has the name.
    pub there: There,
    /// Files on disk that take the place of what is gone.
    pub replacing: HashSet<PathBuf>,
    /// None: the old one stays.
    pub comment: Option<String>,
    pub pool: &'a Pool,
    pub status: &'a Status,
    pub stop: &'a StopToken,
    /// Has those that were left out before.
    pub skipped: Mutex<Vec<Skipped>>,
}
#[derive(Default)]
pub struct Written {
    pub size: u64,
    pub bytes_in: u64,
    pub files: u32,
    pub folders: u32,
    pub skipped: Vec<Skipped>,
    /// Where it is.
    pub archive: PathBuf,
}
impl Written {
    fn count(&mut self, size: u64, folder: bool) {
        self.bytes_in += size;
        self.files += u32::from(!folder);
        self.folders += u32::from(folder);
    }
    /// Which items of an old archive stay.
    fn wanted_of(&mut self, list: &Listing, names: &[String], going: &Going) -> Vec<bool> {
        let stays = |(item, name): (&crate::archive::index::Item, &String)| {
            let stays = !going.takes(item.folder, &item.path, if name.is_empty() { &item.path } else { name });
            if stays {
                self.count(item.size, item.folder);
            }
            stays
        };
        heap::gather(list.items.iter().zip(names).map(stays))
    }
}

/// Copies items from one archive to another.
struct Copying<'a> {
    list: &'a Listing,
    originals: &'a super::Originals,
    to: &'a mut dyn Writer,
}
impl Receiver for Copying<'_> {
    fn begin(&mut self, i: u32) -> Res {
        let (item, name) = (self.list.item(i), &self.originals.names[i as usize]);
        self.to.begin(&New {
            name: if name.is_empty() { &item.path } else { name },
            folder: item.folder,
            size: item.size,
            modified: item.modified,
            attributes: self.originals.attributes[i as usize],
        })
    }
    fn data(&mut self, _: u32, _: u64, data: &[u8]) -> Res {
        self.to.put(data)
    }
    fn end(&mut self, _: u32, _: Option<&Error>) -> Res {
        self.to.end()
    }
}

/// What has been copied from an old archive only counts if the disk has read all of that. It is still there.
fn all_was_read(old: &Contents<Other>, done: Res) -> Res {
    let is_damage = match &done {
        Ok(()) | Err(Fault::Damaged) => true,
        Err(Fault::Error(e)) => e.code == Errc::Corrupt,
        _ => false,
    };
    if is_damage && old.kind.disk_fails() { Err(io::cannot_be_changed(&old.list.path).into()) } else { done }
}

/// Whether a new archive has so many files for whoever opens it, and these are among them (sizes and dates).
fn has_all(new: &Path, mut these: Vec<(u64, u64)>, files: u32, stop: &StopToken) -> Res<bool> {
    let list = match super::open(new, "", None, stop) {
        Ok(there) => there.list,
        Err(Fault::Damaged) => return Ok(false),
        Err(Fault::Error(e)) if matches!(e.code, Errc::Corrupt | Errc::NotAnArchive | Errc::Unsupported) => {
            return Ok(false);
        }
        Err(fault) => return Err(fault),
    };
    let mut there = heap::gather(list.items.iter().filter(|x| !x.folder).map(|x| (x.size, x.modified)));
    there.sort_unstable();
    these.sort_unstable();
    let mut there = there.into_iter();
    let mut is_there = |x: &(u64, u64)| there.find(|y| y >= x) == Some(*x);
    Ok(!list.info.damaged && list.info.files == files && these.iter().all(&mut is_there))
}

/// Writes a new archive with these files. With `update`, what is already in the archive at `target` comes first, without
/// what goes. Replaces the target when everything is there.
pub fn write(mut task: Task) -> Res<Written> {
    // before anything is read or written
    if task.format != Format::SevenZip || task.options.level != Level::Store {
        can_make(task.format)?;
    }
    let new = NewFile::new(task.target)?;
    let mut w = Written::default();
    // Sizes and dates of the files of an old TAR archive that stay, if the library may take them for something else now.
    let mut in_doubt: Option<Vec<(u64, u64)>> = None;
    // the old content comes from where it came from
    let mark = if task.update.is_some() { io::web_mark(task.target) } else { Vec::new() };
    let known = lock(&task.skipped).len();
    let listed = match &task.update {
        Some(going) => Some((open_to_change(task.target, &task.options.password, task.stop)?, going)),
        None => None,
    };
    if task.format == Format::Zip {
        let zip = ZipWriter::new(new.file(), task.options.level, task.status, task.stop);
        let mut comment = task.comment.as_ref().unwrap_or(&task.options.comment).clone().into_bytes();
        if let Some((listed, going)) = &listed {
            let old = File::open(task.target)?;
            let directory = ZipDirectory::read(&old)
                .ok_or_else(|| Error::new(Errc::Unsupported, "This ZIP archive cannot be changed.", task.target))?;
            if task.comment.is_none() {
                comment = directory.comment.clone();
            }
            let wanted = w.wanted_of(&listed.list, &listed.kind.originals().names, going);
            let belongs = listed.kind.items_in_zip().unwrap_or(&[]);
            if belongs.len() != directory.entries.len() {
                return Err(Fault::Damaged);
            }
            for (e, belongs) in directory.entries.iter().zip(belongs) {
                let stays = match belongs {
                    Belongs::To(i) => wanted[*i as usize],
                    Belongs::Nowhere => true,
                    Belongs::ReplacedBy(_) => false,
                };
                if stays {
                    zip.copy(&old, e, directory.record(e), true)?;
                }
            }
            all_was_read(listed, Ok(()))?;
        }
        if task.options.password.is_empty() {
            zip.add(&task.found, task.pool, &task.skipped)?;
        } else if !task.found.is_empty() {
            add_encrypted(&zip, &task)?;
        }
        w.size = zip.finish(&comment)?;
    } else if task.format == Format::SevenZip {
        // files of one kind side by side make it smaller
        let extension = |f: &Found| {
            let name = f.name.rsplit('/').next().unwrap_or("");
            io::lower(name.rfind('.').filter(|&dot| dot != 0).map_or("", |dot| &name[dot..]))
        };
        heap::sort_by_key(&mut task.found, extension);
        let (level, password) = (task.options.level, &task.options.password);
        let mut out = SevenZipWriter::new(new.file(), level, password, task.pool, task.status, task.stop)?;
        if let Some((listed, going)) = &listed {
            let (list, originals) = (&listed.list, listed.kind.originals());
            let wanted = w.wanted_of(list, &originals.names, going);
            let copying = &mut Copying { list, originals, to: &mut out };
            all_was_read(listed, listed.kind.walk(list, &wanted, copying, task.stop))?;
        }
        add_files(&mut out, &task.found, &task)?;
        w.size = out.finish()?;
    } else {
        let (level, status) = (task.options.level, task.status);
        let mut out = TarWriter::new(new.file(), task.format, level, task.pool, status, task.stop)?;
        if let Some((listed, going)) = &listed {
            let wanted = w.wanted_of(&listed.list, &listed.kind.originals().names, going);
            let done = listed.kind.copy_tar(&listed.list, &wanted, task.stop, &mut |data| out.copy(data));
            all_was_read(
                listed,
                done.map(|is_doubtful| {
                    let files = listed.list.items.iter().zip(&wanted).filter(|(x, wanted)| **wanted && !x.folder);
                    in_doubt = is_doubtful.then(|| heap::gather(files.map(|(x, _)| (x.size, x.modified))));
                }),
            )?;
        }
        add_files(&mut out, &task.found, &task)?;
        w.size = out.finish()?;
    }
    drop(listed); // or nobody could replace it
    w.skipped = core::mem::take(&mut lock(&task.skipped));
    let mut missing: HashSet<&Path> = HashSet::new();
    for s in &w.skipped[known..] {
        missing.make_room();
        missing.insert(&s.path);
    }
    let (mut files, mut folders) = (0, 0);
    for f in task.found.iter().filter(|f| !missing.contains(f.source.as_path())) {
        files += u32::from(!f.folder);
        folders += u32::from(f.folder);
    }
    drop(missing);
    w.bytes_in += task.status.bytes_read.load(Ordering::Relaxed);
    w.files += files;
    w.folders += folders;
    if task.stop.stopped() {
        return Err(Fault::Cancelled);
    }
    task.status.phase(Phase::Finishing);
    // When reading fails halfway, a file whose old version is not in the new archive must not get lost.
    let lost = |s: &&Skipped| !task.options.skip_unreadable || task.replacing.contains(&s.path);
    if let Some(s) = w.skipped[known..].iter().find(lost) {
        return Err(s.reason.clone().into());
    }
    new.file().set_size(w.size)?;
    #[cfg(test)]
    crate::archive::tests::perhaps_spoil(new.file(), task.stop);
    if let Some(stay) = in_doubt
        && !has_all(new.temporary(), stay, w.files, task.stop)?
    {
        let detail = "Furl can't make this change to the archive.";
        return Err(Error::new(Errc::Unsupported, detail, task.target).into());
    }
    if task.options.prove {
        crate::archive::prove(&new, task.options, task.status, task.stop)?;
    }
    w.archive = new.put_in_place(&mark, task.there)?;
    Ok(w)
}
