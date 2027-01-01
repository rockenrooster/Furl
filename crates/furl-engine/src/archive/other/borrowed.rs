//! What 7-Zip's library can read.
use core::sync::atomic::{AtomicU64, Ordering};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, TryLockError};

use super::Receiver;
use super::catalog::{Belongs, Catalog, Handover, Outcome, Parcel, SMALL, may_lack, name_without_ending, share_out};
use super::seven_zip::{Opened, SevenZip};
use super::volumes::{Known, Volumes};
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::index::Item;
use crate::base::heap::{self, Roomy, RoomyTable};
use crate::base::pool::lock;
use crate::base::{Fault, Res};
use crate::{ArchiveInfo, DAMAGED_OR_LOCKED, Errc, Error, Format, StopToken};

pub struct BorrowedArchive {
    pub catalog: Catalog,
    /// Of the archive itself. What is listed can still be had.
    damage: Option<Error>,
    library: &'static SevenZip,
    path: PathBuf,
    password: String,
    known: Arc<Known>,
    /// Does one thing at a time.
    opened: Mutex<Opened>,
    position: Arc<AtomicU64>,
    /// By item.
    entry_of: Vec<u32>,
    /// Links and devices.
    links: Vec<bool>,
    /// Others whose contents nobody can have, by item.
    why_not: HashMap<u32, &'static str>,
    /// Files that can have a password of their own.
    may_have_another: Vec<bool>,
    /// They are said to be empty but have the checksum of something, in ZIP files. The library passes over them without a word.
    not_empty: Vec<bool>,
}

pub fn open(
    library: &'static SevenZip, path: &Path, password: &str, known: &Arc<Known>, stop: &StopToken,
) -> Res<Contents<BorrowedArchive>> {
    let mut opened = library.open(path, password, known, stop)?;
    let error = |code| Fault::from(Error::new(code, "", path));
    let all = core::mem::take(&mut opened.items);
    let mut info = ArchiveInfo::default();
    // one of two files with the same name is never an older state of the other one on a disk
    let mut catalog = Catalog::default();
    catalog.all_stay = opened.is_disk;
    let mut links = false;
    for x in &all {
        if x.size.is_none() && !x.folder && !x.link && !x.device {
            let detail = "This archive doesn't list file sizes.";
            return Err(Error::new(Errc::Unsupported, detail, path).into());
        }
        let size = if x.folder || x.link { 0 } else { x.size.unwrap_or(0) };
        let (folder, modified, attributes) = (x.folder, x.modified, x.attributes);
        let item = Item { folder, size, modified, attributes, ..Default::default() };
        info.encrypted |= x.encrypted;
        links |= x.link && !x.folder;
        let own = if x.name.is_empty() && all.len() == 1 { name_without_ending(path) } else { x.name.clone() };
        catalog.add(&own, true, item, x.packed)?;
    }
    info.locked = info.encrypted && password.is_empty();
    if info.encrypted && !info.locked {
        try_password(&mut opened, &all, path, stop)?;
    }
    catalog.finish();
    let entry_of = catalog.entries();
    info.format = if opened.format_name == "7z" { Format::SevenZip } else { Format::Other };
    info.format_name = opened.format_name.into();
    info.has_checksums = opened.has_checksums;
    info.is_disk = opened.is_disk;
    info.comment = core::mem::take(&mut opened.comment);
    let alone = !opened.in_program && !Volumes::is_in_parts(path); // or the rest would get lost
    info.can_change = info.format == Format::SevenZip && !links && alone;
    let mut damage = None;
    if opened.is_damaged {
        damage = Some(Error::new(Errc::Corrupt, opened.flaw, path));
        info.damaged = true;
        info.flaw = opened.flaw.into();
        info.can_change = false;
        if catalog.items.is_empty() {
            return Err(error(Errc::Corrupt));
        }
    }
    let (is_zip, has_one_password) = (opened.format_name == "ZIP", opened.proves_password);
    let mut why_not = HashMap::new();
    for (i, &k) in entry_of.iter().enumerate() {
        if let Some(why) = all[k as usize].why_not {
            why_not.make_room();
            why_not.insert(i as u32, why);
        }
    }
    let mut list = Listing::new(path.to_path_buf(), core::mem::take(&mut catalog.items), info)?;
    share_out(&mut list, opened.is_disk)?;
    let kind = BorrowedArchive {
        catalog,
        damage,
        library,
        path: path.to_path_buf(),
        password: password.into(),
        known: known.clone(),
        position: opened.position.clone(),
        opened: Mutex::new(opened),
        not_empty: heap::gather(entry_of.iter().map(|&k| {
            let x = &all[k as usize];
            is_zip && !x.folder && !x.link && x.size == Some(0) && x.checksum != 0
        })),
        links: heap::gather(entry_of.iter().map(|&k| all[k as usize].link || all[k as usize].device)),
        why_not,
        may_have_another: heap::gather(entry_of.iter().map(|&k| !has_one_password && all[k as usize].encrypted)),
        entry_of,
    };
    Ok(Contents { list, kind })
}

/// Some kinds only notice a wrong password when what comes out makes no sense. So does a file that is damaged: then the password is right if another one can be read with it, all of it.
fn try_password(opened: &mut Opened, all: &[super::seven_zip::Item], path: &Path, stop: &StopToken) -> Res {
    /// Nobody knows how much comes before the end of a file that is not right.
    const ENOUGH: u64 = 4 << 20;
    const LARGE: u64 = 64 << 20;
    /// Nobody goes further than that if the archive does not say where its blocks begin: all that lies in front may have to be unpacked.
    const NEAR: usize = 64;
    let secret = |x: &super::seven_zip::Item| x.encrypted && !x.folder && x.size.unwrap_or(0) != 0;
    let some = all.iter().enumerate().filter(|(_, x)| secret(x)).take(NEAR);
    let Some((smallest, itself)) = some.min_by_key(|(_, x)| x.size) else { return Ok(()) };
    match read_one(opened, smallest, ENOUGH, stop)? {
        None => return Ok(()),
        Some(why) if why.code == Errc::Unsupported => return Err(why.into()),
        Some(_) if opened.proves_password => return Ok(()),
        Some(_) => {}
    }
    // Of each block the first one, as all that lies in front of a file has to be unpacked as well, and that may be the damaged one.
    let mut firsts: Vec<(bool, u64, usize)> = Vec::new();
    let mut last = None;
    for (n, (k, x)) in all.iter().enumerate().filter(|(_, x)| secret(x)).enumerate() {
        if if x.block.is_none() { n < NEAR } else { x.block != last } {
            firsts.add((x.block != itself.block, x.size.unwrap_or(0), k));
        }
        last = x.block;
    }
    firsts.retain(|x| x.2 != smallest && x.1 <= LARGE);
    firsts.sort_unstable();
    let tries = if itself.block.is_some() { 8 } else { 2 };
    for (_, _, k) in firsts.into_iter().take(tries) {
        if read_one(opened, k, u64::MAX, stop)?.is_none() {
            return Ok(());
        }
    }
    Err(Error::new(Errc::WrongPassword, "", path).into())
}
/// Whether an item can be read, or why not. More than `most` bytes are enough.
fn read_one(opened: &mut Opened, item: usize, most: u64, stop: &StopToken) -> Res<Option<Error>> {
    struct Try {
        why: Option<Error>,
        most: u64,
        enough: bool,
    }
    impl Receiver for Try {
        fn begin(&mut self, _: u32) -> Res {
            Ok(())
        }
        fn data(&mut self, _: u32, offset: u64, _: &[u8]) -> Res {
            self.enough = offset > self.most;
            if self.enough { Err(Fault::Cancelled) } else { Ok(()) }
        }
        fn end(&mut self, _: u32, why: Option<&Error>) -> Res {
            self.why = why.cloned();
            Ok(())
        }
    }
    let mut receiver = Try { why: None, most, enough: false };
    match opened.extract(&[item as u32], &mut receiver, stop) {
        Ok(()) => {}
        Err(_) if receiver.enough => {}
        Err(Fault::Damaged) => receiver.why = Some(Errc::Corrupt.into()),
        Err(fault) => return Err(fault),
    }
    Ok(receiver.why)
}

impl BorrowedArchive {
    fn item(&self, entry: u32) -> u32 {
        match self.catalog.belongs[entry as usize] {
            Belongs::To(i) => i,
            _ => unreachable!("only entries of items are unpacked"),
        }
    }
    /// For a second one at the same time the archive is opened again.
    fn unpack(&self, entries: &[u32], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        match self.opened.try_lock() {
            Ok(mut opened) => opened.extract(entries, receiver, stop),
            Err(TryLockError::Poisoned(e)) => e.into_inner().extract(entries, receiver, stop),
            Err(TryLockError::WouldBlock) => {
                let mut opened = self.library.open(&self.path, &self.password, &self.known, stop)?;
                opened.extract(entries, receiver, stop)
            }
        }
    }

    /// Goes through the items that are `wanted` (one flag for each), folders among them, in the order of the archive.
    pub fn walk(&self, list: &Listing, wanted: &[bool], receiver: &mut dyn Receiver, stop: &StopToken) -> Res {
        struct Pass<'a> {
            a: &'a BorrowedArchive,
            list: &'a Listing,
            to: &'a mut dyn Receiver,
            got: u64,
            ended: usize,
        }
        impl Receiver for Pass<'_> {
            fn begin(&mut self, entry: u32) -> Res {
                self.got = 0;
                self.to.begin(self.a.item(entry))
            }
            fn data(&mut self, entry: u32, offset: u64, data: &[u8]) -> Res {
                let i = self.a.item(entry);
                self.got = offset + data.len() as u64;
                if self.got > self.list.item(i).size {
                    return Err(Fault::Damaged);
                }
                self.to.data(i, offset, data)
            }
            fn end(&mut self, entry: u32, why: Option<&Error>) -> Res {
                let i = self.a.item(entry);
                let item = self.list.item(i);
                if let Some(why) = why {
                    return Err(Error::new(why.code, why.detail.clone(), &item.path).into());
                }
                if self.got != item.size {
                    return Err(Fault::Damaged);
                }
                self.ended += 1;
                self.to.end(i, None)
            }
        }
        let mut entries: Vec<u32> =
            heap::gather(wanted.iter().zip(&self.entry_of).filter(|(wanted, _)| **wanted).map(|(_, &e)| e));
        entries.sort_unstable();
        let mut pass = Pass { a: self, list, to: receiver, got: 0, ended: 0 };
        if !entries.is_empty() {
            self.unpack(&entries, &mut pass, stop)?;
        }
        if pass.ended == entries.len() { Ok(()) } else { Err(Fault::Damaged) }
    }
}

/// Hands contents on to the target.
struct Unpacking<'a> {
    a: &'a BorrowedArchive,
    list: &'a Listing,
    request: &'a Request<'a>,
    outcome: &'a Outcome<'a>,
    others: &'a Handover<'a>,
    small: Vec<u8>,
    got: u64,
    /// By entry. The library passes over some of them without a word.
    missing: Vec<bool>,
    enough: bool,
}
impl Unpacking<'_> {
    fn size(&self, item: u32) -> u64 {
        self.list.item(item).size.min(self.request.limit.unwrap_or(u64::MAX))
    }
}
impl Receiver for Unpacking<'_> {
    fn begin(&mut self, entry: u32) -> Res {
        self.got = 0;
        self.small.clear();
        self.request.status.current(&self.list.item(self.a.item(entry)).path);
        Ok(())
    }
    fn data(&mut self, entry: u32, offset: u64, mut data: &[u8]) -> Res {
        let Request { target, status, limit, job, .. } = *self.request;
        let i = self.a.item(entry);
        let most = self.size(i);
        if offset + data.len() as u64 > most {
            if limit.is_none() {
                return Err(Fault::Damaged);
            }
            data = &data[..most.saturating_sub(offset) as usize];
        }
        if most <= SMALL {
            self.small.add_all(data);
        } else if !data.is_empty() {
            // the target copies it, as nobody is sure of sizes here
            unsafe { target.write(i, offset, data) }?;
        }
        self.got += data.len() as u64;
        job.done(data.len() as u64);
        status.bytes_packed.store(self.a.position.load(Ordering::Relaxed), Ordering::Relaxed);
        if limit.is_some() && self.got == most {
            if !self.small.is_empty() {
                unsafe { target.write(i, 0, &self.small) }?;
            }
            self.enough = true;
            return Err(Fault::Cancelled);
        }
        Ok(())
    }
    fn end(&mut self, entry: u32, why: Option<&Error>) -> Res {
        let i = self.a.item(entry);
        self.missing[entry as usize] = false;
        if let Some(why) = why
            && matches!(why.code, Errc::Unsupported | Errc::WrongPassword)
        {
            return self.outcome.refuse(i, why.clone());
        }
        let good = why.is_none() && self.got == self.size(i);
        if !good && self.a.may_have_another[i as usize] {
            return self.outcome.refuse(i, Error::new(Errc::Corrupt, DAMAGED_OR_LOCKED, ""));
        }
        if self.size(i) > SMALL || !good {
            return self.outcome.close(i, good);
        }
        self.others.put(Parcel { items: vec![i], data: core::mem::take(&mut self.small), good })
    }
}

impl Kind for BorrowedArchive {
    fn may_lack(&self) -> Option<Error> {
        match &self.damage {
            Some(e) if !e.detail.is_empty() => Some(Error { code: Errc::NotFound, ..e.clone() }),
            damage => may_lack(damage),
        }
    }
    fn sizes_are_certain(&self) -> bool {
        false
    }
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        list.item(item).size != 0 || self.links[item as usize] || self.not_empty[item as usize]
    }
    fn more_files(&self) -> Vec<PathBuf> {
        lock(&self.opened).volumes()
    }
    fn disk_fails(&self) -> bool {
        self.known.any()
    }
    fn decode(&self, list: &Listing, request: Request) -> Res {
        let outcome = Outcome::new(request.target, &list.items, request.status);
        let mut entries: Vec<u32> = Vec::new();
        for &i in &request.items {
            if list.item(i).folder || !self.has_content(list, i) {
                continue;
            }
            if self.links[i as usize] {
                outcome.link(i, Error::new(Errc::Unsupported, "Links and devices are not extracted.", ""))?;
            } else if let Some(&why) = self.why_not.get(&i) {
                outcome.refuse(i, Error::new(Errc::Unsupported, why, ""))?;
            } else if self.not_empty[i as usize] {
                outcome.close(i, false)?;
            } else {
                entries.add(self.entry_of[i as usize]);
            }
        }
        if !entries.is_empty() {
            entries.sort_unstable();
            let mut missing = heap::filled(false, self.catalog.belongs.len());
            entries.iter().for_each(|&e| missing[e as usize] = true);
            let unpack = |others: &Handover| {
                let (outcome, request) = (&outcome, &request);
                let (small, got, enough) = (Vec::new(), 0, false);
                let mut to = Unpacking { a: self, list, request, outcome, others, small, got, missing, enough };
                match self.unpack(&entries, &mut to, request.job.stop) {
                    Err(_) if to.enough => return Ok(()),
                    Ok(()) | Err(Fault::Damaged) => {}
                    Err(fault) => return Err(fault),
                }
                let mut lost = entries.iter().filter(|&&e| to.missing[e as usize]);
                lost.try_for_each(|&e| outcome.close(self.item(e), false))
            };
            let write = |p: &Parcel| {
                for &i in &p.items {
                    if !p.data.is_empty() {
                        unsafe { request.target.write(i, 0, &p.data) }?;
                    }
                    outcome.close(i, true)?;
                }
                Ok(())
            };
            Handover::run(request.job.pool, unpack, &write)?;
        }
        let all = request.items.len() >= list.info.files as usize;
        outcome.verdict(&self.damage, all, request.limit.is_none())
    }
}
