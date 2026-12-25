//! Anything that the library of Windows can read.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::Receiver;
use super::catalog::{Belongs, Catalog, Handover, Outcome, Parcel, SMALL, name_without_ending, share_out};
use super::reader::{Manner, Reader, tidy_name};
use super::volumes::Volumes;
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::{Item, MOST_RAW};
use crate::archive::io::File;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::{Fault, Res};
use crate::{ArchiveInfo, Errc, Error, Format, StopToken, format_of};

pub struct WindowsArchive {
    pub catalog: Catalog,
    /// Of the archive itself. What is listed can still be had.
    damage: Option<Error>,
    path: PathBuf,
    password: String,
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

/// `no_directory`: it may be a ZIP file whose directory cannot be used.
pub fn open(path: &Path, password: &str, stop: &StopToken, no_directory: bool) -> Res<Contents<WindowsArchive>> {
    let mut manner = Manner::default();
    let held = File::open(path).ok();
    loop {
        match read_list(path, password, stop, no_directory, manner)? {
            Ok((mut list, mut kind)) => {
                share_out(&mut list)?;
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

type Read = Result<(Listing, WindowsArchive), Manner>;
/// Another manner if it has to be read once more in that.
fn read_list(path: &Path, password: &str, stop: &StopToken, no_directory: bool, manner: Manner) -> Res<Read> {
    let mut r = Reader::open(path, password, stop, manner)?;
    let mut info = ArchiveInfo::default();
    let mut a = WindowsArchive {
        catalog: Catalog::default(),
        damage: None,
        path: path.to_path_buf(),
        password: password.into(),
        _held: None,
        manner,
        sizes: Vec::new(),
        begins: Vec::new(),
        twins: HashMap::new(),
        links: HashMap::new(),
        links_among: Vec::new(),
        needs: HashMap::new(),
    };
    // For further names of the same file: the entry, and the one that its content comes with; links have none.
    let mut by_name: HashMap<String, (u32, Option<u32>)> = HashMap::new();
    let mut checked = false;
    let mut monotonic = true;
    while next_of_damaged(&mut r, !a.sizes.is_empty(), &mut a.damage)? {
        let encrypted = r.is_encrypted();
        info.encrypted |= encrypted;
        if encrypted && password.is_empty() {
            return Err(Error::new(Errc::PasswordRequired, "", path).into());
        }
        let folder = r.is_folder();
        a.links.make_room();
        a.twins.make_room();
        let mut item = Item { folder, modified: r.modified(), attributes: r.attributes(), ..Default::default() };
        let entry = a.catalog.belongs.len() as u32;
        let found = r.name();
        if found.is_none() && !manner.old_names {
            return Ok(Err(Manner { old_names: true, ..manner }));
        }
        // what nobody can read is not the same name
        let mut name = found.unwrap_or_else(|| format!("unnamed {}", entry + 1));
        if r.is_single_file() {
            name = name_without_ending(path);
        }
        by_name.make_room();
        let mut remember = |content| by_name.insert(tidy_name(&name, false), (entry, content));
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
                    let detail = "This is another name of a file that is not in the archive.";
                    let missing = Error::new(Errc::Unsupported, detail, "");
                    a.links.insert(entry, if first.is_some() { link_error() } else { missing });
                }
            }
            by_name.insert(tidy_name(&name, false), (entry, content));
        } else if !r.is_file() {
            a.links.insert(entry, link_error());
            remember(None);
        } else {
            remember(Some(entry));
            match r.size() {
                Some(size) => item.size = size,
                // nobody knows before everything has been unpacked
                None => r.content(|at, data| {
                    let Some(next) = at.checked_add(data.len() as u64) else {
                        return Err(Fault::Damaged);
                    };
                    if next > MOST_RAW {
                        return Err(Fault::Damaged);
                    }
                    item.size = next;
                    Ok(true)
                })?,
            }
            // a wrong password shows with the first file that has one
            if encrypted && item.size != 0 && !checked {
                checked = true;
                r.content(|_, _| Ok(false))?;
            }
        }
        let pos = r.begin();
        if a.begins.last().is_some_and(|&prev| pos < prev) {
            monotonic = false;
        }
        a.sizes.add(item.size);
        a.begins.add(pos);
        // in TAR archives a backslash is a letter like any other
        a.catalog.add(&name, !is_tar(r.format()), item, 0)?;
    }
    a.begins.add(r.begin());
    let corrupt = || Some(Error::new(Errc::Corrupt, "", path));
    if r.is_damaged() && a.damage.is_none() {
        a.damage = corrupt();
    }
    // Something packed that is empty or full of zeros looks like a TAR archive with nothing in it.
    if a.catalog.belongs.is_empty() && r.is_packed() && !format_of(path).is_some_and(is_tar) {
        if !manner.one_file {
            return Ok(Err(Manner { one_file: true, ..manner }));
        }
        a.catalog.add(&name_without_ending(path), false, Item::default(), 0)?;
        a.sizes.add(0);
    }
    info.format = r.format();
    info.format_name = r.format_name();
    info.has_checksums = r.has_checksums();
    // TAR archives are copied as they are. Of 7z only files and folders are. A ZIP file that comes here has peculiarities,
    // see `ZipDirectory::read()`.
    info.can_change = monotonic
        && (is_tar(info.format) || (info.format == Format::SevenZip && a.links.is_empty() && a.twins.is_empty()));
    if no_directory && info.format == Format::Zip && !r.is_packed() && a.damage.is_none() {
        a.damage = corrupt();
    }
    info.damaged = a.damage.is_some();
    // or what else there is would get lost
    if info.damaged || Volumes::is_in_parts(path) || Volumes::single(path)?.without_program()?.has_program() {
        info.can_change = false;
    }
    a.catalog.finish();
    a.links_among = heap::filled(false, a.catalog.items.len());
    for &entry in a.links.keys() {
        if let Some(i) = a.catalog.belongs[entry as usize].item() {
            a.links_among[i] = true;
        }
    }
    let list = Listing::new(path.to_path_buf(), core::mem::take(&mut a.catalog.items), info);
    Ok(Ok((list, a)))
}

const TAR_BLOCK: usize = 512;
impl WindowsArchive {
    fn reader(&self, stop: &StopToken) -> Res<Reader> {
        Reader::open(&self.path, &self.password, stop, self.manner)
    }

    /// Goes through the items that are `wanted` (one flag for each) of a TAR archive, byte by byte: nothing gets lost, not
    /// even what nobody here knows about. An error if something else is needed by what is wanted.
    pub fn copy_tar(
        &self, list: &Listing, wanted: &[bool], stop: &StopToken, put: &mut dyn FnMut(&[u8]) -> Res,
    ) -> Res {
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
        let mut r = Reader::open(&self.path, "", stop, Manner { one_file: true, ..Default::default() })?;
        if !r.next()? {
            return Err(Fault::Damaged);
        }
        let (mut e, count) = (0, belongs.len());
        // In front of an entry there can be headers that say more about it, and go with it, or about all that follow, and
        // stay. `look` is where the next one may be, `until` where the last one ends.
        let (mut look, mut until, mut keep) = (0, 0, false);
        let mut after_global = false;
        let mut header: Vec<u8> = Vec::new();
        r.content(|mut at, mut data| {
            while !data.is_empty() {
                if e == count {
                    if data.iter().all(|&b| b == 0) {
                        return Ok(true);
                    }
                    return Err(refuse("Something follows behind the end of this archive, so it cannot be changed."));
                }
                let up_to = |end: u64| end.saturating_sub(at).min(data.len() as u64) as usize;
                if self.begins[e + 1] < at {
                    return Err(Fault::Damaged);
                }
                let mut n = up_to(self.begins[e + 1]);
                if at < until {
                    n = n.min(up_to(until));
                    if keep {
                        put(&data[..n])?;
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
                            return Err(refuse("This archive cannot be changed in this way."));
                        }
                        keep = global || stays[e];
                        if keep {
                            put(&header)?;
                        }
                        if b"gxXKLNVA".contains(&kind) {
                            let Some(size) = tar_size(header[124..136].try_into().unwrap()) else {
                                return Err(Fault::Damaged);
                            };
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
        if e == count { Ok(()) } else { Err(Fault::Damaged) }
    }

    /// Goes through the items that are `wanted` (one flag for each), folders among them, in the order of the archive.
    pub fn walk(&self, list: &Listing, wanted: &[bool], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        let good = |b: bool| if b { Ok(()) } else { Err(Fault::Damaged) };
        let mut r = self.reader(stop)?;
        let mut left = heap::copy_of(wanted);
        for belongs in &self.catalog.belongs {
            good(r.next()?)?;
            let Belongs::To(i) = *belongs else { continue };
            if !core::mem::replace(&mut left[i as usize], false) {
                continue;
            }
            receiver.begin(i)?;
            let size = list.item(i).size;
            let mut got = 0;
            if size != 0 {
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
        for entry in 0..belongs.len() as u32 {
            if left == 0 {
                break;
            }
            if !r.next()? {
                return Err(Fault::Damaged);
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
                continue;
            }
            left -= to.len();
            status.current(&list.item(to[0]).path);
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
                Err(Fault::Error(e)) if matches!(e.code, Errc::Corrupt | Errc::Unsupported) => {
                    for &i in &to {
                        if e.code == Errc::Corrupt {
                            outcome.close(i, false)?;
                        } else {
                            outcome.refuse(i, (*e).clone())?;
                        }
                    }
                    if !r.is_lost() {
                        continue;
                    }
                    // nothing behind that can be reached any more
                    for b in &belongs[entry as usize + 1..] {
                        if let Belongs::To(i) = *b
                            && core::mem::replace(&mut wanted[i as usize], false)
                        {
                            outcome.refuse(i, (*e).clone())?;
                        }
                    }
                    return Ok(());
                }
                Err(fault) => return Err(fault),
            }
            let good = got == size;
            if small {
                others.put(Parcel { items: to, data: data_of_small, good })?;
            } else {
                to.iter().try_for_each(|&i| outcome.close(i, good))?;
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
/// Digits, or a binary number with a mark in front.
fn tar_size(field: [u8; 12]) -> Option<u64> {
    if field[0] & 0x80 != 0 {
        if field[0] & 0x40 != 0 || field[0] != 0x80 || field[1..4] != [0, 0, 0] {
            return None;
        }
        return Some(field[4..].iter().fold(0u64, |n, &b| n << 8 | u64::from(b)));
    }
    Some(field.iter().filter(|b| (b'0'..=b'7').contains(b)).fold(0, |n, b| n * 8 + u64::from(b - b'0')))
}

impl Kind for WindowsArchive {
    fn sizes_are_certain(&self) -> bool {
        false
    }
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        list.item(item).size != 0 || self.links_among[item as usize]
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
        let all = request.items.len() >= list.info.files as usize;
        outcome.verdict(&self.damage, all, request.limit.is_none())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn sizes_in_tar_headers() {
        assert_eq!(super::tar_size(*b"00000001750\0"), Some(0o1750));
        assert_eq!(super::tar_size(*b" 17 \0\0\0\0\0\0\0\0"), Some(0o17));
        assert_eq!(super::tar_size([0x80, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 2]), Some((1 << 32) + 2));
        assert_eq!(super::tar_size([0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]), None);
        assert_eq!(super::tar_size([0x80, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]), None);
    }
}
