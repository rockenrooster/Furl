//! Anything that libarchive can read, the library of the system.
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::Receiver;
use super::catalog::{
    Belongs, Catalog, Handover, Outcome, Parcel, SMALL, incomplete_name, may_lack, name_without_ending, share_out,
};
use super::pack::can_make;
use super::reader::{Manner, Reader, tidy_name};
use super::volumes::{Known, Volumes};
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::Item;
use crate::archive::io::File;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::{Fault, Res};
use crate::{ArchiveInfo, Errc, Error, Format, PART_RECOVERED, StopToken, format_of};

pub struct LibraryArchive {
    pub catalog: Catalog,
    /// Of the archive itself. What is listed can still be had.
    damage: Option<Error>,
    /// Packed as a whole: only a checksum behind everything tells whether the contents are right.
    is_packed: bool,
    /// A single file, packed, whose end is missing. What there is of it goes by another name.
    is_incomplete: bool,
    path: PathBuf,
    password: String,
    known: Arc<Known>,
    /// It is read again for its contents: nobody may put another one in its place meanwhile.
    _held: Option<File>,
    manner: Manner,
    /// By entry.
    sizes: Vec<u64>,
    /// The same, and where the last one ends.
    begins: Vec<u64>,
    /// Entries that are further names of this one.
    twins: HashMap<u32, Vec<u32>>,
    /// Entries without content of their own, and why.
    links: HashMap<u32, Error>,
    /// Where links lead, if they can be extracted: that is their content.
    targets: HashMap<u32, Vec<u8>>,
    /// By item.
    links_among: Vec<bool>,
    /// By further names: the entry they are another name of.
    needs: HashMap<u32, u32>,
}

const fn is_tar(f: Format) -> bool {
    matches!(f, Format::Tar | Format::TarGz | Format::TarBz2 | Format::TarXz | Format::TarZst)
}
fn link_error() -> Error {
    Error::new(Errc::Unsupported, "Links and devices are not extracted.", "")
}

/// `no_directory`: it may be a ZIP file whose directory cannot be used. `another`: the one that is there belongs to something inside of it.
pub fn open(
    path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken, no_directory: bool, another: bool,
) -> Res<Contents<LibraryArchive>> {
    let mut manner = Manner { no_directory: another, ..Default::default() };
    let held = File::open(path).ok();
    loop {
        match read_list(path, password, known, stop, no_directory, manner)? {
            Ok((mut list, mut kind)) => {
                share_out(&mut list, false)?;
                kind._held = held;
                return Ok(Contents { list, kind });
            }
            Err(better) => manner = better,
        }
    }
}

/// Goes on to the next entry. If the archive is damaged there, those before it can still be had.
fn next_of_damaged(r: &mut Reader, any: bool, damage: &mut Option<Error>) -> Res<bool> {
    match r.next() {
        Err(Fault::Error(e)) if e.code == Errc::Corrupt && any => {
            *damage = Some(*e);
            Ok(false)
        }
        r => r,
    }
}

/// Whether a password is right, as far as the files say that come by. The first one that has a password only has to begin well. If it does not, it can be damaged, or have a password of its own. Then another one has to be right to the
/// last byte: with a wrong password the first ones can look right by chance.
#[derive(Default)]
struct Trying {
    fits: bool,
    /// What the first one has said, if it did not begin well.
    why: Option<Error>,
    tries: u32,
}
impl Trying {
    const MOST: u32 = 8;
    /// No other one that is larger is tried.
    const LARGE: u64 = 64 << 20;

    /// The reader is at a file with a password.
    fn look(&mut self, r: &mut Reader, size: u64) -> Res {
        let is_first = self.why.is_none();
        if self.fits || !is_first && (self.tries == Self::MOST || size > Self::LARGE) {
            return Ok(());
        }
        self.tries += 1;
        let mut got = 0;
        let read = r.content(|at, data| {
            got = at + data.len() as u64;
            Ok(!is_first)
        });
        match read {
            Err(Fault::Error(e)) if matches!(e.code, Errc::WrongPassword | Errc::Corrupt) && !r.is_lost() => {
                // that says more than damage
                if is_first || e.code == Errc::WrongPassword {
                    self.why = Some(*e);
                }
            }
            read => {
                read?;
                self.fits = is_first || got == size;
            }
        }
        Ok(())
    }
    /// An error if it is right for nothing.
    fn verdict(self) -> Res {
        match self.why.filter(|why| !self.fits && why.code == Errc::WrongPassword) {
            Some(why) => Err(why.into()),
            None => Ok(()),
        }
    }
}

type Read = Result<(Listing, LibraryArchive), Manner>;
/// Another manner if it has to be read once more in that.
fn read_list(
    path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken, no_directory: bool, manner: Manner,
) -> Res<Read> {
    let mut r = Reader::open(path, password, known, stop, manner)?;
    let mut info = ArchiveInfo::default();
    let mut a = LibraryArchive {
        catalog: Catalog::default(),
        damage: None,
        is_packed: false,
        is_incomplete: false,
        path: path.to_path_buf(),
        password: password.into(),
        known: known.clone(),
        _held: None,
        manner,
        sizes: Vec::new(),
        begins: Vec::new(),
        twins: HashMap::new(),
        links: HashMap::new(),
        targets: HashMap::new(),
        links_among: Vec::new(),
        needs: HashMap::new(),
    };
    // For further names of the same file: the entry, and the one that its content comes with; links have none.
    let mut by_name: HashMap<String, (u32, Option<u32>)> = HashMap::new();
    let mut trying = Trying::default();
    while next_of_damaged(&mut r, !a.sizes.is_empty(), &mut a.damage)? {
        let encrypted = r.is_encrypted();
        info.encrypted |= encrypted;
        info.locked |= encrypted && password.is_empty();
        let folder = r.is_folder();
        a.links.make_room();
        a.twins.make_room();
        let mut item = Item { folder, modified: r.modified(), attributes: r.attributes(), ..Default::default() };
        let entry = a.catalog.belongs.len() as u32;
        let found = r.name();
        if found.is_none() && !manner.old_names {
            return Ok(Err(Manner { old_names: true, ..manner }));
        }
        let is_readable = found.is_some() || r.is_single_file();
        let mut name = found.unwrap_or_else(|| r.unreadable_name());
        if r.is_single_file() {
            name = name_without_ending(path);
        }
        by_name.make_room();
        // whoever refers to a file by its name does not mean one whose name nobody can read
        let key = if is_readable { tidy_name(&name, false) } else { format!("/{entry}") };
        let mut remember = |content| by_name.insert(key.clone(), (entry, content));
        if folder {
        } else if let Some(twin) = r.twin() {
            let first = by_name.get(&tidy_name(&twin, false)).copied();
            if let Some((first, _)) = first {
                a.needs.make_room();
                a.needs.insert(entry, first);
            }
            let content = first.and_then(|f| f.1);
            match content {
                Some(content) => {
                    a.twins.entry(content).or_default().push(entry);
                    item.size = a.sizes[content as usize];
                }
                None => {
                    let detail = "The file this hard link refers to is missing from the archive.";
                    let missing = Error::new(Errc::Unsupported, detail, "");
                    a.links.insert(entry, if first.is_some() { link_error() } else { missing });
                }
            }
            by_name.insert(key, (entry, content));
        } else if let Some(to) = r.link() {
            item.size = to.len() as u64;
            a.targets.make_room();
            a.targets.insert(entry, to);
            remember(None);
        } else if !r.is_file() {
            a.links.insert(entry, link_error());
            remember(None);
        } else {
            remember(Some(entry));
            let read = match r.size() {
                Some(size) => {
                    item.size = size;
                    if encrypted && size != 0 && !password.is_empty() { trying.look(&mut r, size) } else { Ok(()) }
                }
                None if encrypted && password.is_empty() => {
                    return Err(Error::new(Errc::PasswordRequired, "", path).into());
                }
                // nobody knows before everything has been unpacked
                None => r.content(|at, data| {
                    item.size = at + data.len() as u64;
                    Ok(true)
                }),
            };
            match read {
                // Each file can have a password of its own. Nobody can tell where one ends that is not even told how large it is, so that is as if the archive ended here.
                Err(Fault::Error(e)) if e.code == Errc::WrongPassword && trying.fits => {
                    a.damage = Some(Error::new(Errc::Corrupt, "", path));
                    break;
                }
                Err(Fault::Error(e))
                    if e.code == Errc::Corrupt
                        && item.size != 0
                        && r.is_single_file()
                        // so little of a TAR archive that nobody recognizes it
                        && !format_of(path).is_some_and(is_tar)
                        && r.is_cut_off() =>
                {
                    a.damage = Some(*e);
                    a.is_incomplete = true;
                    name = incomplete_name(&name);
                }
                read => read?,
            }
            // whoever had to read all of it to know how large it is knows that as well
            trying.fits |= encrypted && item.size != 0 && r.size().is_none();
        }
        a.sizes.add(item.size);
        a.begins.add(r.begin());
        // in TAR archives a backslash is a letter like any other
        match is_readable {
            true => a.catalog.add(&name, !is_tar(r.format()), item, 0)?,
            false => a.catalog.add_unreadable(&name, item, 0)?,
        }
    }
    trying.verdict()?;
    a.begins.add(r.begin());
    a.is_packed = r.is_packed();
    let corrupt = || Some(Error::new(Errc::Corrupt, "", path));
    // Some leave out the zeros at the end of a TAR archive. But if this is the first of several parts, and it ends with a whole file, the others are missing.
    if is_tar(r.format()) && !r.is_packed() && a.damage.is_none() {
        let file = Volumes::open(path, known)?;
        if file.is_alone(path) && r.begin() >= file.size() {
            a.damage = corrupt();
        }
    }
    if r.is_damaged() && a.damage.is_none() {
        a.damage = corrupt();
    }
    // Zeros look like a TAR archive with nothing in it.
    let is_called_tar = format_of(path).is_some_and(is_tar);
    if a.catalog.belongs.is_empty() && !r.is_packed() && is_tar(r.format()) && !is_called_tar {
        // Something else has lost its beginning. Nobody may hear that all of it is in order.
        return Err(Error::new(Errc::NotAnArchive, "", path).into());
    }
    // So does something packed that is empty or full of them.
    if a.catalog.belongs.is_empty() && r.is_packed() && !is_called_tar {
        if !manner.one_file {
            return Ok(Err(Manner { one_file: true, ..manner }));
        }
        a.catalog.add(&name_without_ending(path), false, Item::default(), 0)?;
        a.sizes.add(0);
    }
    info.more_behind = a.damage.is_none() && r.has_more_behind()?;
    info.format = r.format();
    info.format_name = r.format_name();
    info.has_checksums = r.has_checksums();
    // TAR archives are copied as they are. Of 7z only files and folders are. A ZIP file that comes here has peculiarities,
    // see `ZipDirectory::read()`.
    info.can_change = is_tar(info.format) && can_make(info.format).is_ok()
        || (info.format == Format::SevenZip && a.links.is_empty() && a.twins.is_empty());
    if no_directory && info.format == Format::Zip && !r.is_packed() && a.damage.is_none() {
        a.damage = corrupt();
    }
    info.damaged = a.damage.is_some();
    // or what else there is would get lost
    if info.damaged
        || info.more_behind
        || Volumes::is_in_parts(path)
        || Volumes::single(path, known)?.without_program()?.has_program()
    {
        info.can_change = false;
    }
    a.catalog.finish();
    a.links_among = heap::filled(false, a.catalog.items.len());
    for &entry in a.links.keys() {
        if let Some(i) = a.catalog.belongs[entry as usize].item() {
            a.links_among[i] = true;
        }
    }
    let list = Listing::new(path.to_path_buf(), core::mem::take(&mut a.catalog.items), info)?;
    Ok(Ok((list, a)))
}

const TAR_BLOCK: usize = 512;
impl LibraryArchive {
    fn reader(&self, stop: &StopToken) -> Res<Reader> {
        Reader::open(&self.path, &self.password, &self.known, stop, self.manner)
    }

    /// Goes through the items that are `wanted` (one flag for each) of a TAR archive, byte by byte: nothing gets lost, not
    /// even what nobody here knows about. An error if something else is needed by what is wanted. True if something goes in front of an entry that
    /// the library may read differently without it, see `is_peculiar()`: then somebody has to look at what it makes of the new archive.
    pub fn copy_tar(
        &self, list: &Listing, wanted: &[bool], stop: &StopToken, put: &mut dyn FnMut(&[u8]) -> Res,
    ) -> Res<bool> {
        let refuse = |detail: &str| Fault::from(Error::new(Errc::Unsupported, detail, &self.path));
        let belongs = &self.catalog.belongs;
        let mut stays: Vec<bool> = heap::gather(belongs.iter().map(|b| match b {
            Belongs::To(i) => wanted[*i as usize],
            Belongs::Nowhere => true,
            Belongs::ReplacedBy(_) => false,
        }));
        // Further names of a file only say which one it is. That has to come before them.
        for e in (0..belongs.len()).rev() {
            let Some(&first) = self.needs.get(&(e as u32)) else { continue };
            if !stays[e] || stays[first as usize] {
                continue;
            }
            if let Belongs::To(i) | Belongs::ReplacedBy(i) = belongs[first as usize]
                && !wanted[i as usize]
            {
                // an old version would come back
                let path = &list.item(i).path;
                return Err(refuse(&format!(
                    "\"{path}\" cannot be removed or replaced: the archive has other names for this file."
                )));
            }
            stays[first as usize] = true;
        }
        let mut r = Reader::open(&self.path, "", &self.known, stop, Manner { one_file: true, ..Default::default() })?;
        if !r.next()? {
            return Err(Fault::Damaged);
        }
        let (mut e, count) = (0, belongs.len());
        // In front of an entry there can be headers that say more about it, and go with it, or about all that follow, and
        // stay. `look` is where the next one may be, `until` where the last one ends.
        let (mut look, mut until, mut keep) = (0, 0, false);
        let mut after_global = false;
        let (mut has_gone, mut is_doubtful) = (false, false);
        let mut notes: Vec<u8> = Vec::new(); // the end of those that stand in front of an entry, as far as they have come
        let mut header: Vec<u8> = Vec::new();
        r.content(|mut at, mut data| {
            while !data.is_empty() {
                if e == count {
                    if data.iter().all(|&b| b == 0) {
                        return Ok(true);
                    }
                    return Err(refuse(EXTRA_DATA));
                }
                let up_to = |end: u64| (end - at).min(data.len() as u64) as usize;
                let mut n = up_to(self.begins[e + 1]);
                if at < until {
                    n = n.min(up_to(until));
                    if keep {
                        put(&data[..n])?;
                        if has_gone && !is_doubtful {
                            notes.add_all(&data[..n]);
                            is_doubtful = speak_of_holes(&notes);
                            notes.drain(..notes.len().saturating_sub(HOLES.len() - 1));
                        }
                    }
                } else if at < look + TAR_BLOCK as u64 {
                    n = n.min(up_to(look + TAR_BLOCK as u64));
                    header.add_all(&data[..n]);
                    if header.len() == TAR_BLOCK {
                        look = 0;
                        let kind = header[156];
                        let global = kind == b'g';
                        if global && after_global {
                            // not everybody takes two of them for the same entry
                            return Err(refuse("Furl can't make this change to the archive."));
                        }
                        keep = global || stays[e];
                        if keep {
                            put(&header)?;
                            is_doubtful |= has_gone && is_peculiar(&header);
                        }
                        has_gone |= !stays[e];
                        notes.clear();
                        if b"gxXKLNVA".contains(&kind) {
                            let size = tar_size(header[124..136].try_into().unwrap());
                            let size = size.checked_next_multiple_of(TAR_BLOCK as u64).unwrap_or(u64::MAX);
                            until = (at + n as u64).saturating_add(size);
                            look = until;
                            after_global |= global;
                        } else if keep {
                            after_global = false;
                        }
                        header.clear();
                    }
                } else if stays[e] {
                    put(&data[..n])?;
                }
                at += n as u64;
                data = &data[n..];
                if at == self.begins[e + 1] {
                    e += 1;
                    (look, until) = (at, 0);
                }
            }
            Ok(true)
        })?;
        if e == count { Ok(is_doubtful) } else { Err(Fault::Damaged) }
    }

    /// Goes through the items that are `wanted` (one flag for each), folders among them, in the order of the archive.
    pub fn walk(&self, list: &Listing, wanted: &[bool], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        let good = |b: bool| if b { Ok(()) } else { Err(Fault::Damaged) };
        let mut r = self.reader(stop)?;
        let mut left = heap::copy_of(wanted);
        for (entry, belongs) in self.catalog.belongs.iter().enumerate() {
            good(r.next()?)?;
            let Belongs::To(i) = *belongs else { continue };
            if !core::mem::replace(&mut left[i as usize], false) {
                continue;
            }
            receiver.begin(i)?;
            let size = list.item(i).size;
            let mut got = 0;
            if let Some(to) = self.targets.get(&(entry as u32)) {
                receiver.data(i, 0, to)?;
                got = size;
            } else if size != 0 {
                r.content(|at, data| {
                    let end = at + data.len() as u64;
                    good(end <= size)?;
                    receiver.data(i, at, data)?;
                    got = end;
                    Ok(true)
                })?;
            }
            good(got == size)?;
            receiver.end(i, None)?;
        }
        good(!r.next()?)
    }

    /// A reader that has passed over everything up to this entry. None if it can't.
    fn behind(&self, entry: u32, stop: &StopToken) -> Res<Option<Reader>> {
        let mut r = self.reader(stop)?;
        for _ in 0..=entry {
            match r.next() {
                Ok(true) => {}
                Err(fault) if !fault.is_damage() => return Err(fault),
                _ => return Ok(None),
            }
        }
        Ok(Some(r))
    }
    fn unpack_all(
        &self, list: &Listing, request: &Request, mut wanted: Vec<bool>, outcome: &Outcome, others: &Handover,
    ) -> Res {
        let Request { target, job, status, limit, .. } = *request;
        let mut left = wanted.iter().filter(|&&w| w).count();
        let mut r = self.reader(job.stop)?;
        let belongs = &self.catalog.belongs;
        let most =
            list.items.iter().enumerate().filter(|(i, x)| !x.folder && self.has_content(list, *i as u32)).count();
        let all = left == most;
        // The library gives up at damage in some kinds, XAR for example, although what is behind it may not depend on that. Then another reader starts from the front and passes over it. Nobody knows which files do depend
        // on it, so this can fail for one after the other, and there has to be an end to it.
        const AGAIN: u64 = 8;
        let (mut spent, mut why_lost) = (0u64, None::<Box<Error>>);
        let refuse_rest = |wanted: &mut [bool], from: u32, why: &Error| -> Res {
            for b in &belongs[from as usize..] {
                if let Belongs::To(i) = *b
                    && core::mem::replace(&mut wanted[i as usize], false)
                {
                    outcome.refuse(i, why.clone())?;
                }
            }
            Ok(())
        };
        // Of a CAB file it only looks at the checksum at the end of a block, and by then files that lie in there have come out. So nobody can say which of them are right.
        let late = |e: Box<Error>| Error::new(Errc::Corrupt, "", &e.path).into();
        for entry in 0..belongs.len() as u32 {
            if left == 0 {
                break;
            }
            match (r.next(), &why_lost) {
                (Ok(true), _) => {}
                (Ok(false), Some(why)) => return refuse_rest(&mut wanted, entry, why),
                (Err(fault), Some(why)) if fault.is_damage() => return refuse_rest(&mut wanted, entry, why),
                (Ok(false), None) => return Err(Fault::Damaged),
                (Err(fault), _) => return Err(fault),
            }
            status.bytes_packed.store(r.position(), core::sync::atomic::Ordering::Relaxed);
            // what this content is for: the entry and its other names
            let mut to: Vec<u32> = Vec::new();
            let mut add = |e: u32| {
                if let Belongs::To(i) = belongs[e as usize]
                    && core::mem::replace(&mut wanted[i as usize], false)
                {
                    to.add(i);
                }
            };
            add(entry);
            if let Some(why) = self.links.get(&entry) {
                for i in to {
                    outcome.link(i, why.clone())?;
                    left -= 1;
                }
                continue;
            }
            if r.twin().is_some() {
                continue;
            }
            self.twins.get(&entry).into_iter().flatten().for_each(|&e| add(e));
            if to.is_empty() {
                if !r.can_pass_over()
                    && let Err(fault) = r.content(|_, _| Ok(true))
                {
                    match fault {
                        Fault::Error(e) if e.code == Errc::Corrupt => {
                            refuse_rest(&mut wanted, entry + 1, &e)?;
                            return Err(late(e));
                        }
                        fault => return Err(fault),
                    }
                }
                continue;
            }
            left -= to.len();
            status.current(&list.item(to[0]).path);
            if let Some(target) = self.targets.get(&entry) {
                let data = &target[..target.len().min(limit.unwrap_or(u64::MAX) as usize)];
                job.done((data.len() * to.len()) as u64);
                others.put(Parcel { items: to, data: heap::copy_of(data), good: true })?;
                continue;
            }
            let size = self.sizes[entry as usize].min(limit.unwrap_or(u64::MAX));
            let small = size <= SMALL;
            let mut data_of_small = Vec::new();
            let mut got = 0;
            let done = r.content(|at, data| {
                if at + data.len() as u64 > size && limit.is_none() {
                    return Err(Error::new(Errc::Corrupt, "", &self.path).into());
                }
                let end = (at + data.len() as u64).min(size);
                if end > at {
                    let part = &data[..(end - at) as usize];
                    if small {
                        data_of_small.add_all(part);
                    } else {
                        for &i in &to {
                            // the target copies it, as nobody is sure of sizes here
                            unsafe { target.write(i, at, part) }?;
                        }
                    }
                    job.done((part.len() * to.len()) as u64);
                }
                got = got.max(end);
                Ok(got < size || limit.is_none())
            });
            match done {
                Ok(()) => {}
                // that is as much as there is, see `read_list()`
                Err(Fault::Error(e)) if self.is_incomplete && e.code == Errc::Corrupt && got != 0 => {}
                // It has been right for the first file that has one, see `open()`, but each can have a password of its own.
                Err(Fault::Error(e)) if matches!(e.code, Errc::Corrupt | Errc::Unsupported | Errc::WrongPassword) => {
                    for &i in &to {
                        if e.code == Errc::Corrupt {
                            outcome.close(i, false)?;
                        } else {
                            outcome.refuse(i, (*e).clone())?;
                        }
                    }
                    if !r.is_lost() && r.can_pass_over() {
                        continue;
                    }
                    if !r.can_pass_over() && e.code == Errc::Corrupt {
                        refuse_rest(&mut wanted, entry + 1, &e)?;
                        return Err(late(e));
                    }
                    if left == 0 {
                        return Ok(());
                    }
                    spent += r.position();
                    if e.code == Errc::Corrupt
                        && !self.is_packed
                        && r.can_pass_over()
                        && spent <= AGAIN.saturating_mul(r.size_of_all())
                        && let Some(other) = self.behind(entry, job.stop)?
                    {
                        r = other;
                        why_lost = Some(e);
                        continue;
                    }
                    return refuse_rest(&mut wanted, entry + 1, &e);
                }
                Err(fault) => return Err(fault),
            }
            let good = got == size || self.is_incomplete;
            if small {
                others.put(Parcel { items: to, data: data_of_small, good })?;
            } else {
                to.iter().try_for_each(|&i| outcome.close(i, good))?;
            }
        }
        if !r.can_pass_over() && limit.is_none() {
            // up to the end of the block that the last one lies in
            const BLOCK: u64 = 0x8000;
            let mut behind = 0;
            while behind < BLOCK && r.next()? {
                let before = behind;
                r.content(|at, data| {
                    behind = before + at + data.len() as u64;
                    Ok(behind < BLOCK)
                })?;
            }
        }
        let mut lost = (0u32..).zip(&wanted).filter(|x| *x.1);
        lost.try_for_each(|(i, _)| outcome.close(i, false))?;
        // whoever wants everything wants to know whether the checksum at the very end is right
        if all && limit.is_none() && self.damage.is_none() {
            while r.next()? {}
        }
        Ok(())
    }
}
/// Joined TAR archives, for example: whoever writes a new one would lose what is behind the first.
pub const EXTRA_DATA: &str = "Furl can't edit this archive because it contains extra data at the end.";
/// How notes in front of an entry of a TAR archive begin that say where a file has holes.
const HOLES: &[u8] = b"GNU.sparse.";
fn speak_of_holes(notes: &[u8]) -> bool {
    (0..notes.len()).any(|i| notes[i] == b'G' && notes[i..].starts_with(HOLES))
}
/// What the library makes of most entries of a TAR archive only depends on what stands there. But it goes by what has come before to tell whether a hard link that names a size
/// has contents as well, and what notes about holes mean that are not complete. Kinds that are hardly ever seen may be like that, too.
fn is_peculiar(header: &[u8]) -> bool {
    match header[156] {
        b'1' => tar_size(header[124..136].try_into().unwrap()) != 0,
        kind => !b"0\x00234567gxXKL".contains(&kind),
    }
}
/// Digits, or a binary number with a mark in front.
fn tar_size(field: [u8; 12]) -> u64 {
    if field[0] & 0x80 != 0 {
        return field.iter().enumerate().fold(0, |n, (i, &b)| n << 8 | u64::from(if i == 0 { b & 0x7f } else { b }));
    }
    field.iter().filter(|b| (b'0'..=b'7').contains(b)).fold(0, |n, b| n * 8 + u64::from(b - b'0'))
}

impl Kind for LibraryArchive {
    fn may_lack(&self) -> Option<Error> {
        may_lack(&self.damage)
    }
    fn sizes_are_certain(&self) -> bool {
        false
    }
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        list.item(item).size != 0 || self.links_among[item as usize]
    }
    fn tells_in_the_end(&self) -> bool {
        true
    }
    fn disk_fails(&self) -> bool {
        self.known.any()
    }
    fn decode(&self, list: &Listing, request: Request) -> Res {
        let mut wanted = heap::filled(false, list.items.len());
        for &i in &request.items {
            wanted[i as usize] = !list.item(i).folder && self.has_content(list, i);
        }
        let outcome = Outcome::new(request.target, &list.items, request.status);
        if wanted.contains(&true) {
            let write = |p: &Parcel| {
                for &i in &p.items {
                    if !p.data.is_empty() {
                        unsafe { request.target.write(i, 0, &p.data) }?;
                    }
                    outcome.close(i, p.good)?;
                }
                Ok(())
            };
            let unpack = |others: &Handover| self.unpack_all(list, &request, wanted, &outcome, others);
            Handover::run(request.job.pool, unpack, &write)?;
        }
        // If the checksum behind everything is wrong or missing, any file can be the one that is damaged, and also the only one that somebody wants.
        let all = self.is_packed || request.items.len() >= list.info.files as usize;
        let verdict = outcome.verdict(&self.damage, all, request.limit.is_none());
        verdict.map_err(|fault| match fault {
            Fault::Error(e) if self.is_incomplete && e.code == Errc::Corrupt && !request.target.is_a_test() => {
                Error { detail: PART_RECOVERED.into(), ..*e }.into()
            }
            fault => fault,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_in_tar_headers() {
        assert_eq!(super::tar_size(*b"00000001750\0"), 0o1750);
        assert_eq!(super::tar_size(*b" 17 \0\0\0\0\0\0\0\0"), 0o17);
        assert_eq!(super::tar_size([0x80, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2]), (1 << 32) + 2);
    }
}
