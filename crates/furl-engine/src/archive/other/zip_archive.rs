//! ZIP files, read by many threads at once.
use core::sync::atomic::{AtomicBool, Ordering};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::catalog::{Catalog, Outcome};
use super::reader::{Manner, Reader};
use super::volumes::{Known, Until, Volumes};
use super::zip::{ZipDirectory, ZipFacts, headers_agree, unpack};
use super::zip_writer::behind_one;
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::Item;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::Priority;
use crate::base::{Fault, Res, trace};
use crate::{ArchiveInfo, Errc, Error, Format, MethodShare, StopToken};

pub struct ZipArchive {
    pub catalog: Catalog,
    path: PathBuf,
    password: String,
    known: Arc<Known>,
    file: Volumes,
    directory: ZipDirectory,
    /// By entry.
    facts: Vec<ZipFacts>,
    /// By item.
    entry_of: Vec<u32>,
}

pub fn open(
    path: &Path, file: Volumes, directory: ZipDirectory, password: &str, known: &Arc<Known>, stop: &StopToken,
) -> Res<Contents<ZipArchive>> {
    let mut info = ArchiveInfo {
        format: Format::Zip,
        format_name: "ZIP".into(),
        // or that would get lost
        can_change: !directory.in_front && !directory.behind && !Volumes::is_in_parts(path),
        bytes_packed: file.size(),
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
    info.locked = info.encrypted && password.is_empty();
    catalog.finish();
    let entry_of = catalog.entries();
    let mut list = Listing::new(path.to_path_buf(), core::mem::take(&mut catalog.items), info)?;
    for (e, &i) in list.entries.iter_mut().zip(&list.order) {
        e.packed = catalog.packed[i as usize];
    }
    let (path, password, known) = (path.to_path_buf(), password.into(), known.clone());
    let kind = ZipArchive { catalog, path, password, known, file, directory, facts, entry_of };
    if list.info.encrypted && !list.info.locked {
        kind.check_password(stop)?;
    }
    Ok(Contents { list, kind })
}

/// Whether something is wrong with a single entry, and others may be in order.
fn is_about_one(fault: &Fault) -> bool {
    use Errc::*;
    match fault {
        Fault::Damaged => true,
        Fault::Error(e) => matches!(e.code, Corrupt | Unsupported | WrongPassword | NotAnArchive),
        _ => false,
    }
}
impl ZipArchive {
    /// For all entries, in the order in which they lie in the file, as here. The library knows all methods and ciphers.
    fn reader(&self, stop: &StopToken) -> Res<Reader> {
        Reader::open(&self.path, &self.password, &self.known, stop, Manner::default())
    }
    /// For just one, as if there was nothing else. The library goes from one to the next, and does not come past some that are damaged.
    fn reader_of(&self, entry: usize, stop: &StopToken) -> Res<Reader> {
        let e = &self.directory.entries[entry];
        let behind = behind_one(e, self.directory.record(e))?;
        let file = Volumes::open(&self.path, &self.known)?.only(e.at..e.end, behind);
        let mut r = Reader::of(file, &self.path, &self.password, &self.known, stop, Manner::default())?;
        if r.next()? { Ok(r) } else { Err(Fault::Damaged) }
    }
    /// The first file that has a password tells whether this is the right one. But if that file is damaged, the password looks wrong as well. Then it is right if another one can be read with
    /// it, all of it: with a wrong one the first bytes can look right by chance.
    fn check_password(&self, stop: &StopToken) -> Res {
        const TRIES: usize = 8;
        const LARGE: u64 = 64 << 20;
        let mut locked: Vec<usize> =
            heap::gather((0..self.facts.len()).filter(|&k| self.facts[k].encrypted && !self.facts[k].folder));
        let Some(&first) = locked.first() else { return Ok(()) };
        let look = || {
            let mut r = self.reader(stop)?;
            for _ in 0..=first {
                if !r.next()? {
                    return Ok(());
                }
            }
            r.content(|_, _| Ok(false))
        };
        let mut why = match look() {
            Err(why) if is_about_one(&why) => why,
            done => return done,
        };
        let entries = &self.directory.entries;
        locked.retain(|&k| k != first && entries[k].size != 0 && entries[k].packed.max(entries[k].size) <= LARGE);
        locked.sort_by_key(|&k| entries[k].packed);
        for &k in locked.iter().take(TRIES) {
            let mut size = 0;
            let read = self.reader_of(k, stop).and_then(|mut r| {
                r.content(|at, data| {
                    size = at + data.len() as u64;
                    Ok(true)
                })
            });
            match read {
                Ok(()) if size == entries[k].size => return Ok(()),
                Err(fault) if !is_about_one(&fault) => return Err(fault),
                // that says more than that the first one is damaged
                Err(fault) if matches!(&fault, Fault::Error(e) if e.code == Errc::WrongPassword) => why = fault,
                _ => {}
            }
        }
        Err(why)
    }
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
        // the content of the entry where a reader is
        let read = |r: &mut Reader, i: u32| {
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
                Ok(()) => outcome.close(i, got == size && (got != 0 || limit.is_some())),
                Err(Fault::Error(e)) => match e.code {
                    // every file can have a password of its own
                    Errc::Unsupported | Errc::WrongPassword => outcome.refuse(i, *e),
                    Errc::Corrupt => outcome.close(i, false),
                    _ => Err(Fault::Error(e)),
                },
                Err(fault) => Err(fault),
            }
        };
        // each one has to read all headers on its way
        let readers = (bytes >> 23).clamp(1, job.pool.size().min(8) as u64) as usize;
        job.pool.each(readers, Priority::Normal, |_| {
            let mut r = self.reader(job.stop)?;
            for (entry, taken) in taken.iter().enumerate() {
                match r.next() {
                    Ok(true) => {}
                    Err(fault) if !is_about_one(&fault) => return Err(fault),
                    _ => return Ok(()),
                }
                let Some(&i) = wanted.get(&(entry as u32)) else { continue };
                if taken.swap(true, Ordering::Relaxed) {
                    continue;
                }
                read(&mut r, i)?;
                if r.is_lost() {
                    return Ok(());
                }
            }
            Ok(())
        })?;
        // In a damaged archive a reader may have had to give up, and nobody has come to what lies behind that. So each of these is read by itself.
        let rest = wanted.iter().filter(|(entry, _)| !taken[**entry as usize].load(Ordering::Relaxed));
        let mut rest: Vec<(u32, u32)> = heap::gather(rest.map(|(entry, i)| (*entry, *i)));
        rest.sort_unstable();
        job.pool.each(rest.len(), Priority::Normal, |k| {
            job.check()?;
            let (entry, i) = rest[k];
            match self.reader_of(entry as usize, job.stop) {
                Ok(mut r) => read(&mut r, i),
                Err(fault) if is_about_one(&fault) => outcome.close(i, false),
                Err(fault) => Err(fault),
            }
        })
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
    fn disk_fails(&self) -> bool {
        self.known.any()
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
                outcome.link(i, Error::new(Errc::Unsupported, "Links and devices are not extracted.", ""))?;
            } else {
                if f.plain { &mut easy } else { &mut others }.add(i);
            }
        }
        let file = &Until(&self.file, job.stop);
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
            let done = unpack(file, e, record, limit, job.stop, |at, data| {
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
                if headers_agree(file, e, record)? { Ok(()) } else { outcome.close(i as u32, false) }
            })?;
            let is_good = outcome.is_good();
            outcome.result()?;
            if self.directory.behind && is_good {
                let detail = "The archive contains extra data at the end.";
                return Err(Error::new(Errc::Corrupt, detail, &self.path).into());
            }
            return Ok(());
        }
        outcome.result()
    }
}
