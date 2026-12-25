//! ZIP files, read by many threads at once.
use core::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::catalog::{Catalog, Outcome};
use super::reader::{Manner, Reader};
use super::zip::{ZipDirectory, ZipFacts, headers_agree, unpack};
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::Item;
use crate::archive::io::File;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::Priority;
use crate::base::{Fault, Res, trace};
use crate::{ArchiveInfo, Errc, Error, Format, MethodShare, StopToken};

pub struct ZipArchive {
    pub catalog: Catalog,
    path: PathBuf,
    password: String,
    pub(crate) file: File,
    pub(crate) directory: ZipDirectory,
    /// By entry.
    facts: Vec<ZipFacts>,
    /// By item.
    entry_of: Vec<u32>,
}

pub fn open(
    path: &Path, file: File, directory: ZipDirectory, password: &str, stop: &StopToken,
) -> Res<Contents<ZipArchive>> {
    let error = |code| Fault::from(Error::new(code, "", path));
    let mut info = ArchiveInfo {
        format: Format::Zip,
        format_name: "ZIP".into(),
        can_change: !directory.in_front && !directory.behind, // or that would get lost
        bytes_packed: file.size().unwrap_or(0),
        comment: String::from_utf8_lossy(&directory.comment).into_owned(),
        ..Default::default()
    };
    let share = |name: &str| MethodShare { name: name.into(), ..Default::default() };
    let mut shares = [share("Deflate"), share("Stored"), share("Other methods")];
    let mut catalog = Catalog::default();
    let mut facts = heap::list(directory.entries.len());
    for e in &directory.entries {
        let record = directory.record(e);
        let f = ZipFacts::of(e, record);
        let size = if f.folder || f.link { 0 } else { e.size };
        let (folder, modified, attributes) = (f.folder, f.modified, f.attributes);
        info.encrypted |= f.encrypted;
        catalog.add(&f.name, true, Item { folder, size, modified, attributes, ..Default::default() }, e.packed)?;
        facts.push(f);
        let m = &mut shares[match record.method() {
            8 => 0,
            0 => 1,
            _ => 2,
        }];
        m.bytes_in += size;
        m.bytes_packed += e.packed;
    }
    info.methods = shares.into_iter().filter(|m| m.bytes_in != 0).collect();
    if info.encrypted {
        if password.is_empty() {
            return Err(error(Errc::PasswordRequired));
        }
        // The library knows all methods and ciphers. It lists the entries in the order in which they lie in the file, as we
        // do.
        let mut r = Reader::open(path, password, stop, Manner::default())?;
        for f in &facts {
            if !r.next()? {
                break;
            }
            if f.encrypted && !f.folder {
                r.content(|_, _| Ok(false))?;
                break;
            }
        }
    }
    catalog.finish();
    let entry_of = catalog.entries();
    let mut list = Listing::new(path.to_path_buf(), core::mem::take(&mut catalog.items), info);
    for (e, &i) in list.entries.iter_mut().zip(&list.order) {
        e.packed = catalog.packed[i as usize];
    }
    let (path, password) = (path.to_path_buf(), password.into());
    Ok(Contents { list, kind: ZipArchive { catalog, path, password, file, directory, facts, entry_of } })
}

impl ZipArchive {
    /// Encrypted, or packed in ways that are rare in ZIP files.
    fn decode_others(&self, list: &Listing, items: &[u32], request: &Request, outcome: &Outcome) -> Res {
        let Request { target, job, status, limit, .. } = *request;
        let mut wanted: HashMap<u32, u32> = HashMap::new();
        for &i in items {
            wanted.make_room();
            wanted.insert(self.entry_of[i as usize], i);
        }
        let size_of = |i: u32| list.item(i).size.min(limit.unwrap_or(u64::MAX));
        let bytes: u64 = items.iter().map(|&i| size_of(i)).sum();
        let taken: Vec<AtomicBool> = heap::gather(self.facts.iter().map(|_| AtomicBool::new(false)));
        // each one has to read all headers on its way
        let readers = (bytes >> 23).clamp(1, job.pool.size().min(8) as u64) as usize;
        job.pool.each(readers, Priority::Normal, |_| {
            let mut r = Reader::open(&self.path, &self.password, job.stop, Manner::default())?;
            for (entry, taken) in taken.iter().enumerate() {
                match r.next() {
                    Ok(true) => {}
                    Ok(false) => return Err(Fault::Damaged),
                    Err(Fault::Error(e)) if matches!(e.code, Errc::Corrupt | Errc::Unsupported) => return Ok(()),
                    Err(fault) => return Err(fault),
                }
                let Some(&i) = wanted.get(&(entry as u32)) else { continue };
                if taken.swap(true, Ordering::Relaxed) {
                    continue;
                }
                status.current(&list.item(i).path);
                let size = size_of(i);
                let mut got = 0;
                let done = r.content(|at, data| {
                    if at + data.len() as u64 > size && limit.is_none() {
                        return Err(Errc::Corrupt.into());
                    }
                    let end = (at + data.len() as u64).min(size);
                    if end > at {
                        unsafe { target.write(i, at, &data[..(end - at) as usize]) }?;
                        job.done(end - at);
                    }
                    got = got.max(end);
                    Ok(got < size || limit.is_none())
                });
                match done {
                    // who is here has a checksum, so nothing at all is not what it should be
                    Ok(()) => outcome.close(i, got == size && (got != 0 || limit.is_some()))?,
                    Err(Fault::Error(e)) => {
                        match e.code {
                            Errc::Unsupported | Errc::WrongPassword => outcome.refuse(i, *e)?,
                            Errc::Corrupt => outcome.close(i, false)?,
                            _ => return Err(Fault::Error(e)),
                        }
                        if r.is_lost() {
                            return Ok(());
                        }
                    }
                    Err(fault) => return Err(fault),
                }
            }
            Ok(())
        })?;
        // where a reader had to give up, another one may not have come
        for (&entry, &i) in &wanted {
            if !taken[entry as usize].load(Ordering::Relaxed) {
                outcome.close(i, false)?;
            }
        }
        Ok(())
    }
}

impl Kind for ZipArchive {
    fn sizes_are_certain(&self) -> bool {
        false
    }
    /// A file with a checksum is not empty, whatever its size says.
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        let f = &self.facts[self.entry_of[item as usize] as usize];
        list.item(item).size != 0 || f.link || f.crc != 0
    }
    fn decode(&self, list: &Listing, mut request: Request) -> Res {
        request.items.sort_unstable();
        let Request { target, job, status, limit, .. } = request;
        let outcome = Outcome::new(target, &list.items, status);
        let (mut easy, mut others) = (Vec::new(), Vec::new());
        for &i in &request.items {
            if list.item(i).folder || !self.has_content(list, i) {
                continue;
            }
            let f = &self.facts[self.entry_of[i as usize] as usize];
            if f.link {
                outcome.link(i, Error::new(Errc::Unsupported, "Links are not extracted.", ""))?;
            } else {
                if f.plain { &mut easy } else { &mut others }.add(i);
            }
        }
        let entry_of = |i: u32| {
            let e = &self.directory.entries[self.entry_of[i as usize] as usize];
            (e, self.directory.record(e))
        };
        job.pool.each(easy.len(), Priority::Normal, |k| {
            let _span = trace::span("unzip");
            job.check()?;
            let i = easy[k];
            if k % 16 == 0 {
                status.current(&list.item(i).path);
            }
            let (e, record) = entry_of(i);
            let done = unpack(&self.file, e, record, limit, job.stop, |at, data| {
                // the target copies it, as nobody is sure of sizes here
                unsafe { target.write(i, at, data) }?;
                job.done(data.len() as u64);
                Ok(())
            });
            let good = match done {
                Err(Fault::Damaged) => false,
                done => done?,
            };
            status.bytes_packed.fetch_add(e.packed, Ordering::Relaxed);
            outcome.close(i, good)
        })?;
        if !others.is_empty() {
            self.decode_others(list, &others, &request, &outcome)?;
        }
        if target.is_a_test() {
            job.pool.each(list.items.len(), Priority::Normal, |i| {
                let (e, record) = entry_of(i as u32);
                if headers_agree(&self.file, e, record)? { Ok(()) } else { outcome.close(i as u32, false) }
            })?;
            outcome.result()?;
            if self.directory.behind {
                let detail = "Something follows behind the end of the archive.";
                return Err(Error::new(Errc::Corrupt, detail, &self.path).into());
            }
            return Ok(());
        }
        outcome.result()
    }
}
