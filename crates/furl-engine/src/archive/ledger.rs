//! Archives that keep versions of what is in them, one for every snapshot.
//!
//! An ordinary archive is written once, and whoever changes it writes another one. This kind grows in place, and whatever comes in
//! between, all versions that were there before are still there:
//!
//! ```text
//!       0  header, like that of every archive; nobody ever writes there again
//!    4096  first page   \  the newer one of these two counts
//!    8192  second page  /
//!   12288  payloads of groups, and sheets, in any order
//! ```
//!
//! A page is a small list of sheets, with a checksum, and a number that goes up with every change. New data goes behind everything that the
//! current page knows of. When all of it is on the disk for sure, the other page is written, and from then on that one counts. If anything
//! happens before, or to that page while it is being written, the current one still does, and nothing that it knows of has been touched.
//!
//! What the index is in other archives stands on sheets, which are never changed either: the groups, the versions, for every version a
//! list of its files, mostly as the difference to an earlier version, and fingerprints of what is in the groups. A sheet with little on it is
//! written once more together with what is new, so there are never many of them.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use super::container::{Container, Header, Versions, corrupt, stored_size};
use super::crypto::Cipher;
use super::decode::unpack_parts;
use super::group::pack_in_parts;
use super::index::{Group, Index, Item, LATEST_VERSION, MOST_RAW, SoFar};
use super::io::File;
use super::read::read_back;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::pool::Pool;
use crate::base::{Buffer, Fault, Res};
use crate::{Errc, Error, Level, StopToken, Version};

/// Of a page, which is not to share anything that a disk writes at once with something else.
pub const PAGE: usize = 4096;
/// Where everything else begins.
pub const FIRST_DATA: u64 = 3 * PAGE as u64;
/// On one shelf. Each has at least twice as much on it as the one behind it, so this is more than anybody will ever need, and as many
/// as fit on a page.
const MOST_SHEETS: usize = 24;
/// No version is told as a difference to one that is told as a difference to one, and so on, so many times.
const LONGEST_CHAIN: u32 = 32;

/// Something that was written once and is only read from then on.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Sheet {
    pub at: u64,
    /// As it lies in the file.
    pub size: u64,
    pub check: u64,
    /// No two of an archive ever have the same one. It ties encrypted sheets to their place.
    pub serial: u64,
    /// Bytes on it before they were packed.
    pub plain: u64,
}
impl Sheet {
    fn write(&self, w: &mut ByteWriter) {
        w.number(self.at);
        w.number(self.size);
        w.fixed64(self.check);
        w.number(self.serial);
        w.number(self.plain);
    }
    fn read(r: &mut ByteReader) -> Self {
        Self {
            at: r.number_up_to(MOST_RAW),
            size: r.number_up_to(MOST_RAW),
            check: r.fixed64(),
            serial: r.number(),
            plain: r.number(),
        }
    }
}

/// What stands on a page.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Ledger {
    /// Goes up with every change.
    pub count: u64,
    /// The end of the stream and of all that groups have. What has been there once is never used for something else, even if it has gone.
    pub stream: u64,
    pub held: u64,
    pub next_version: u64,
    pub next_serial: u64,
    /// Where the next data goes.
    pub end: u64,
    pub versions: Vec<Sheet>,
    pub groups: Vec<Sheet>,
    pub prints: Vec<Sheet>,
}
/// So that nothing that was encrypted for one purpose can be used for another.
const FOR_PAGES: u64 = 1;
const FOR_SHEETS: u64 = 2;
impl Ledger {
    pub fn new() -> Self {
        Self { next_version: 1, end: FIRST_DATA, ..Default::default() }
    }
    /// Where it is written.
    pub fn place(&self) -> u64 {
        PAGE as u64 * (1 + self.count % 2)
    }
    /// Check, count, size, and what is on it.
    pub fn page(&self, cipher: Option<&Cipher>) -> Res<[u8; PAGE]> {
        let mut w = ByteWriter::new();
        for n in [self.stream, self.held, self.next_version, self.next_serial, self.end] {
            w.number(n);
        }
        for shelf in [&self.versions, &self.groups, &self.prints] {
            w.number(shelf.len() as u64);
            shelf.iter().for_each(|s| s.write(&mut w));
        }
        let mut data = w.into_data();
        if let Some(cipher) = cipher {
            let mut sealed = heap::filled(0, data.len() + Cipher::OVERHEAD);
            cipher.seal_in(&data, &[FOR_PAGES, self.count, 0], &mut sealed)?;
            data = sealed;
        }
        let mut page = [0; PAGE];
        page[8..16].copy_from_slice(&self.count.to_le_bytes());
        page[16..20].copy_from_slice(&(data.len() as u32).to_le_bytes());
        page[20..20 + data.len()].copy_from_slice(&data); // it always fits, see `MOST_SHEETS`
        let check = hash_leaf(&page[8..], 0);
        page[..8].copy_from_slice(&check.to_le_bytes());
        Ok(page)
    }
    /// Whether there is a page in the file that is newer than the one with this count, and complete. If nobody can tell, there may be.
    fn is_newer(file: &File, count: u64) -> bool {
        let mut pages = [0; 2 * PAGE];
        if file.read_at(PAGE as u64, &mut pages).is_err() {
            return true;
        }
        pages.chunks(PAGE).any(|page| {
            let number = |i: usize| u64::from_le_bytes(page[i..i + 8].try_into().unwrap());
            number(0) == hash_leaf(&page[8..], 0) && number(8) > count
        })
    }
    /// None if this page was never written, or not completely.
    fn unpack(page: &[u8], cipher: Option<&Cipher>, path: &Path) -> Res<Option<Self>> {
        let number = |i: usize| u64::from_le_bytes(page[i..i + 8].try_into().unwrap());
        let size = number(16) as u32 as usize;
        if page.len() != PAGE || number(0) != hash_leaf(&page[8..], 0) || size > PAGE - 20 {
            return Ok(None);
        }
        let mut data = heap::copy_of(&page[20..20 + size]);
        let count = number(8);
        if let Some(cipher) = cipher {
            let mut plain = heap::filled(0, size.saturating_sub(Cipher::OVERHEAD));
            if !cipher.open_in(&data, &[FOR_PAGES, count, 0], &mut plain) {
                return Err(Error { code: Errc::WrongPassword, path: path.to_path_buf(), ..Default::default() }.into());
            }
            data = plain;
        }
        let mut r = ByteReader::new(&data);
        let mut x =
            Self { count, stream: r.number_up_to(MOST_RAW), held: r.number_up_to(MOST_RAW), ..Default::default() };
        (x.next_version, x.next_serial, x.end) =
            (r.number_up_to(u32::MAX.into()), r.number(), r.number_up_to(MOST_RAW));
        for shelf in [&mut x.versions, &mut x.groups, &mut x.prints] {
            let n = r.number_up_to(MOST_SHEETS as u64);
            *shelf = heap::gather((0..n).map(|_| Sheet::read(&mut r)));
        }
        Ok((r.ok() && r.at_end()).then_some(x))
    }
    /// What stands on the pages, the newer one first.
    fn read(file: &File, start: u64, cipher: Option<&Cipher>) -> Res<Vec<Self>> {
        let mut pages = [0; 2 * PAGE];
        file.read_at(start + PAGE as u64, &mut pages)?;
        let (mut all, mut fault) = (Vec::new(), None);
        for page in pages.chunks(PAGE) {
            match Self::unpack(page, cipher, file.path()) {
                Ok(x) => all.extend(x),
                Err(e) => fault = Some(e),
            }
        }
        all.sort_by_key(|x| core::cmp::Reverse(x.count));
        if all.is_empty() { Err(fault.unwrap_or_else(|| corrupt(file.path()))) } else { Ok(all) }
    }
}
/// Cuts an archive to the size that it had if nothing has come of what was written behind it. That can end in many ways, also in the middle
/// of a page or by unwinding, and whoever cuts off what a page knows of has destroyed the archive. So the file itself has to say.
pub struct Undo {
    file: Arc<File>,
    size: u64,
    count: u64,
}
impl Undo {
    pub fn new(file: Arc<File>, before: &Ledger) -> Self {
        Self { file, size: before.end, count: before.count }
    }
}
impl Drop for Undo {
    fn drop(&mut self) {
        if !Ledger::is_newer(&self.file, self.count) {
            // Nobody has to rely on it: the next version goes there, whatever there is.
            let _ = self.file.set_size(self.size);
        }
    }
}
/// What to say if the new state is not as it should be.
pub fn mistake(path: &Path) -> Fault {
    let what = "Furl or the disk has made a mistake: what was written cannot be read. It does not count, and does no harm to the archive.";
    Error::new(Errc::Io, what, path).into()
}
/// What nobody has read so far in a state that is going to count.
pub struct Fresh<'a> {
    /// Sheets that begin there or behind.
    pub from: u64,
    pub files: &'a [Item],
    pub pool: &'a Pool,
    pub stop: &'a StopToken,
}
/// Makes a page the one that counts. Everything that it knows of has been written by then: somebody reads what is fresh, because after that
/// there is no way back.
pub fn turn_page(file: &Arc<File>, ledger: &Ledger, cipher: &Option<Arc<Cipher>>, fresh: Fresh) -> Res {
    let page = ledger.page(cipher.as_deref())?;
    let look = || {
        let mut index = Index::default();
        let (file_size, header) = (file.size()?, Header::default());
        let book = Book::open(ledger.clone(), file, 0, file_size, cipher.as_deref(), &mut index)?;
        let last = book.versions.len().checked_sub(1);
        let (file, cipher, book) = (file.clone(), cipher.clone(), Some(Box::new(book)));
        let c = Container { file, start: 0, header, file_size, cipher, index, book, versions: Some(&VERSIONS) };
        if let Some(k) = last {
            c.items_of(k)?;
        }
        // the other shelves have been read to come so far
        let sheets = c.book.as_ref().unwrap().versions.iter().map(|v| &v.items).chain(&ledger.prints);
        for s in sheets.filter(|s| s.at >= fresh.from) {
            c.read_sheet(s)?;
        }
        if fresh.files.is_empty() { Ok(()) } else { read_back(&c, fresh.files, fresh.pool, fresh.stop) }
    };
    look().map_err(|e| if matches!(e, Fault::Damaged) { mistake(file.path()) } else { e })?;
    file.flush()?;
    file.write_at(ledger.place(), &page)?;
    file.flush()?;
    let mut there = [0; PAGE];
    if file.read_at(ledger.place(), &mut there)? == PAGE && there == page { Ok(()) } else { Err(mistake(file.path())) }
}

/// A version as it stands on a sheet.
#[derive(Clone, Default, Debug)]
pub struct Edition {
    pub about: Version,
    pub level: Level,
    /// Its files, told as the difference to the version that comes so many before it. 0: all of them.
    pub back: u32,
    pub items: Sheet,
}

/// Everything that an archive knows about its versions.
#[derive(Default)]
pub struct Book {
    pub ledger: Ledger,
    /// From the oldest one on.
    pub versions: Vec<Edition>,
    /// How many of them stand on each sheet, and how many of the groups.
    of_versions: Vec<usize>,
    of_groups: Vec<usize>,
    /// There is a newer page, but what it tells of is not there. That takes a disk that says that something is written when it is not,
    /// and a power failure; or damage.
    pub lost_the_newest: bool,
}

fn refuse(b: bool) -> Res {
    if b { Ok(()) } else { Err(Fault::Damaged) }
}
/// Reads a sheet and unpacks what is on it.
fn read_sheet(file: &File, start: u64, s: &Sheet, cipher: Option<&Cipher>) -> Res<Vec<u8>> {
    let mut stored = Buffer::<u8>::with_size(usize::try_from(s.size).map_err(|_| Fault::Damaged)?);
    let n = file.read(start + s.at, &mut stored, false)?;
    refuse(n == stored.len() && hash_leaf(&stored, 0) == s.check)?;
    if let Some(cipher) = cipher {
        let mut plain = Buffer::<u8>::with_size(n.checked_sub(Cipher::OVERHEAD).ok_or(Fault::Damaged)?);
        refuse(cipher.open_in(&stored, &[FOR_SHEETS, s.serial], &mut plain))?;
        stored = plain;
    }
    unpack_parts(&stored).ok_or(Fault::Damaged)
}

/// The order that files have in a list: that of the stream, and before it folders and empty files by name. Differences count in it.
pub fn put_in_order(items: &mut [Item]) {
    fn key(x: &Item) -> (bool, u64, &str) {
        (!x.folder, x.start, &x.path)
    }
    items.sort_unstable_by(|a, b| key(a).cmp(&key(b)));
}
/// What an empty file or a folder has in place of a position.
pub fn settle(x: &mut Item) {
    if x.folder || x.size == 0 {
        x.start = 0;
    }
}
fn same(a: &Item, b: &Item) -> bool {
    (a.folder, a.size, a.modified, a.attributes, a.checksum, a.start)
        == (b.folder, b.size, b.modified, b.attributes, b.checksum, b.start)
        && a.path == b.path
}
/// Which of the old ones have gone, and the new ones that are not among them. Both lists are in order.
fn difference<'a>(old: &[Item], new: &'a [Item]) -> (Vec<u32>, Vec<&'a Item>) {
    let key = |x: &Item| (!x.folder, x.start);
    let (mut gone, mut more) = (Vec::new(), Vec::new());
    let mut i = 0;
    for x in new {
        while let Some(o) = old.get(i).filter(|o| (key(o), &o.path) < (key(x), &x.path)) {
            let _ = o;
            gone.add(i as u32);
            i += 1;
        }
        if old.get(i).is_some_and(|o| same(o, x)) {
            i += 1;
        } else {
            more.add(x);
            if old.get(i).is_some_and(|o| (key(o), &o.path) == (key(x), &x.path)) {
                gone.add(i as u32);
                i += 1;
            }
        }
    }
    gone.add_each(i as u32..old.len() as u32);
    (gone, more)
}

impl Book {
    pub fn new() -> Self {
        Self { ledger: Ledger::new(), ..Default::default() }
    }
    /// `index`: gets all groups.
    fn open(
        ledger: Ledger, file: &File, start: u64, file_size: u64, cipher: Option<&Cipher>, index: &mut Index,
    ) -> Res<Self> {
        let mut book = Self::default();
        refuse(ledger.end >= FIRST_DATA && ledger.end <= file_size - start)?;
        // before anybody asks for the memory
        let sheets = [&ledger.versions, &ledger.groups, &ledger.prints].into_iter().flatten();
        refuse(sheets.into_iter().all(|s| s.at >= FIRST_DATA && s.at.saturating_add(s.size) <= ledger.end))?;
        for sheet in &ledger.versions {
            let data = read_sheet(file, start, sheet, cipher)?;
            let before = book.versions.len();
            refuse(book.parse_versions(&data, ledger.next_version).is_some())?;
            book.of_versions.add(book.versions.len() - before);
        }
        let mut so_far = SoFar::anywhere();
        for sheet in &ledger.groups {
            let data = read_sheet(file, start, sheet, cipher)?;
            let before = index.groups.len();
            refuse(index.read_groups(&data, ledger.end, LATEST_VERSION, &mut so_far).is_some())?;
            book.of_groups.add(index.groups.len() - before);
        }
        let last = index.groups.last();
        refuse(last.is_none_or(|g| g.end() <= ledger.stream && g.held_end() <= ledger.held))?;
        book.ledger = ledger;
        // Nothing is there twice, or a small archive could hold any amount of work.
        let used = book.used(&index.groups, cipher.is_some());
        refuse(used.windows(2).all(|x| x[0].1 <= x[1].0))?;
        refuse(used.first().is_none_or(|x| x.0 >= FIRST_DATA) && used.last().is_none_or(|x| x.1 <= book.ledger.end))?;
        Ok(book)
    }
    /// Everything in the file that belongs to something, sorted: beginnings and ends.
    pub fn used(&self, groups: &[Group], encrypted: bool) -> Vec<(u64, u64)> {
        let sheets = [&self.ledger.versions, &self.ledger.groups, &self.ledger.prints];
        let sheets = sheets.into_iter().flatten().chain(self.versions.iter().map(|v| &v.items));
        let mut all: Vec<(u64, u64)> = heap::gather(sheets.map(|s| (s.at, s.at.saturating_add(s.size))));
        for g in groups {
            all.add_each(pieces_of(g, encrypted).map(|p| (p.at, p.at.saturating_add(p.size))));
        }
        all.retain(|x| x.0 != x.1);
        all.sort_unstable();
        all
    }

    pub fn write_versions(all: &[Edition]) -> Vec<u8> {
        let mut w = ByteWriter::new();
        w.number(all.len() as u64);
        for v in all {
            let a = &v.about;
            w.number(a.number.into());
            w.fixed64(a.created);
            w.byte(v.level as u32);
            w.sized(a.comment.as_bytes());
            for n in [a.files.into(), a.folders.into(), a.bytes, a.read, a.added, a.left_out.into(), v.back.into()] {
                w.number(n);
            }
            v.items.write(&mut w);
        }
        w.into_data()
    }
    fn parse_versions(&mut self, data: &[u8], next: u64) -> Option<()> {
        let check = |b: bool| b.then_some(());
        let mut r = ByteReader::new(data);
        for _ in 0..r.number_up_to(data.len() as u64 / 30) {
            let number = r.number_up_to(next.checked_sub(1)?) as u32;
            check(r.ok() && self.versions.last().map_or(0, |v| v.about.number) < number)?;
            let (created, level) = (r.fixed64(), *Level::ALL.get(usize::from(r.byte()))?);
            let comment = String::from_utf8_lossy(r.sized()).into_owned();
            let mut small = || r.number_up_to(u32::MAX.into());
            let (files, folders) = (small() as u32, small() as u32);
            let (bytes, read, added) = (r.number_up_to(MOST_RAW), r.number_up_to(MOST_RAW), r.number_up_to(MOST_RAW));
            let left_out = r.number_up_to(u32::MAX.into()) as u32;
            let back = r.number_up_to(self.versions.len() as u64) as u32;
            let items = Sheet::read(&mut r);
            let about = Version { number, created, comment, files, folders, bytes, read, added, left_out };
            self.versions.add(Edition { about, level, back, items });
        }
        check(r.ok() && r.at_end())
    }

    /// Where the version with this number is in the list; the last one if it is `None`.
    pub fn find(&self, number: Option<u32>) -> Option<usize> {
        match number {
            None => self.versions.len().checked_sub(1),
            Some(n) => self.versions.iter().position(|v| v.about.number == n),
        }
    }
    /// How many differences it takes from a complete list to that of this version, how large they are together, and how large the
    /// complete one is.
    fn chain(&self, k: usize) -> (u32, u64, u64) {
        let (mut length, mut size, mut k) = (0, 0, k);
        while self.versions[k].back != 0 {
            (length, size) = (length + 1, size + self.versions[k].items.plain);
            k -= self.versions[k].back as usize;
        }
        (length, size, self.versions[k].items.plain)
    }
}

/// A piece of a group's payload: from which byte of it on, as it is stored, where that lies, and how much there is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PayloadPiece {
    pub from: u64,
    pub at: u64,
    pub size: u64,
}
pub fn pieces_of(g: &Group, encrypted: bool) -> impl Iterator<Item = PayloadPiece> {
    let all = stored_size(g, encrypted);
    let ends = g.cuts.iter().map(move |c| c.0.min(all)).chain([all]);
    let begins = core::iter::once((0, g.at)).chain(g.cuts.iter().copied());
    begins.zip(ends).map(|((from, at), end)| PayloadPiece { from, at, size: end.saturating_sub(from) })
}

pub static VERSIONS: Versions = Versions { open: Container::open_book, all_files: Container::all_files };
impl Container {
    /// What comes behind the header of an archive that keeps versions: its groups, and the files of one version. `which`: its number,
    /// `None` for the latest one.
    pub fn open_book(&mut self, which: Option<u32>) -> Res {
        let (cipher, path) = (self.cipher.as_deref(), self.file.path());
        let damaged = |e: Fault| if matches!(e, Fault::Damaged) { corrupt(path) } else { e };
        let mut open = Err(corrupt(path));
        for (i, ledger) in Ledger::read(&self.file, self.start, cipher)?.into_iter().enumerate() {
            let mut index = Index::default();
            open = Book::open(ledger, &self.file, self.start, self.file_size, cipher, &mut index)
                .map(|book| (book, index));
            match &mut open {
                Err(Fault::Damaged) => continue,
                Ok((book, _)) => book.lost_the_newest = i != 0,
                _ => {}
            }
            break;
        }
        let (book, index) = open.map_err(damaged)?;
        self.index = index;
        self.book = Some(Box::new(book));
        let book = self.book.as_ref().unwrap();
        let Some(k) = book.find(which) else {
            let detail = match which {
                Some(n) => format!("There is no version {n} in this archive."),
                None => return Ok(()), // all of them have been deleted
            };
            return Err(Error::new(Errc::InvalidArgument, detail, path).into());
        };
        let v = &book.versions[k];
        (self.index.level, self.index.created) = (v.level, v.about.created);
        self.index.comment = v.about.comment.clone();
        self.index.items = self.items_of(k).map_err(damaged)?;
        Ok(())
    }
    /// The files of all versions, each once.
    fn all_files(&self) -> Res<Vec<Item>> {
        let book = self.book.as_ref().unwrap();
        if book.lost_the_newest {
            return Err(Error::new(Errc::Corrupt, "The newest version is damaged.", self.file.path()).into());
        }
        let mut files: BTreeMap<u64, Item> = BTreeMap::new();
        for k in 0..book.versions.len() {
            for x in self.items_of(k)?.into_iter().filter(|x| !x.folder && x.size != 0) {
                let there = files.entry(x.start).or_insert_with(|| x.clone());
                refuse((there.size, there.checksum) == (x.size, x.checksum))?;
            }
        }
        let all: Vec<Item> = heap::gather(files.into_values());
        refuse(all.windows(2).all(|x| x[0].start + x[0].size <= x[1].start))?;
        Ok(all)
    }
    /// The files of number k in the list of versions.
    pub fn items_of(&self, k: usize) -> Res<Vec<Item>> {
        let book = self.book.as_ref().unwrap();
        let mut chain = vec![k];
        while let k = *chain.last().unwrap()
            && let back @ 1.. = book.versions[k].back
        {
            chain.add(k - back as usize);
        }
        let mut items = Vec::new();
        for k in chain.into_iter().rev() {
            items = self.go_on(items, &book.versions[k].items)?;
        }
        Ok(items)
    }
    /// Applies the differences on a sheet to a list.
    pub fn go_on(&self, mut items: Vec<Item>, sheet: &Sheet) -> Res<Vec<Item>> {
        let data = read_sheet(&self.file, self.start, sheet, self.cipher.as_deref())?;
        let mut r = ByteReader::new(&data);
        let mut parse = || {
            let mut gone = heap::filled(false, items.len());
            let mut at = 0;
            for _ in 0..r.number_up_to(items.len() as u64) {
                at += r.number_up_to((items.len() as u64).checked_sub(at)?);
                *gone.get_mut(at as usize)? = true;
                at += 1;
            }
            let mut gone = gone.into_iter();
            items.retain(|_| !gone.next().unwrap());
            r.ok().then(|| Index::read_items(&self.index.groups, r.rest(), sheet.size))?
        };
        let more = parse().ok_or(Fault::Damaged)?;
        items.add_each(more);
        put_in_order(&mut items);
        let files = items.iter().filter(|x| !x.folder && x.size != 0);
        let mut end = 0;
        for x in files {
            refuse(x.start >= end)?;
            end = x.start + x.size;
        }
        Ok(items)
    }
    pub fn read_sheet(&self, sheet: &Sheet) -> Res<Vec<u8>> {
        read_sheet(&self.file, self.start, sheet, self.cipher.as_deref())
    }
}

/// Writes sheets, one behind the other.
pub struct Scribe<'a> {
    pub write: &'a dyn Fn(u64, &[u8]) -> Res,
    pub cipher: Option<&'a Cipher>,
    pub pool: &'a Pool,
    /// Where the next one goes, and its number.
    pub at: u64,
    pub serial: u64,
}
impl Scribe<'_> {
    pub fn put(&mut self, plain: &[u8]) -> Res<Sheet> {
        let mut stored = pack_in_parts(plain, self.pool)?;
        if let Some(cipher) = self.cipher {
            let mut sealed = heap::filled(0, stored.len() + Cipher::OVERHEAD);
            cipher.seal_in(&stored, &[FOR_SHEETS, self.serial], &mut sealed)?;
            stored = sealed;
        }
        let size = stored.len() as u64;
        let sheet =
            Sheet { at: self.at, size, check: hash_leaf(&stored, 0), serial: self.serial, plain: plain.len() as u64 };
        (self.write)(self.at, &stored)?;
        self.at += size;
        self.serial += 1;
        Ok(sheet)
    }
    /// Takes a sheet over as it is.
    pub fn copy(&mut self, from: &File, s: &Sheet) -> Res<Sheet> {
        let mut buffer = Buffer::<u8>::new();
        let mut done = 0;
        while done < s.size {
            buffer.resize((s.size - done).min(16 << 20) as usize);
            if from.read(s.at + done, &mut buffer, false)? != buffer.len() {
                return Err(Fault::Damaged);
            }
            (self.write)(self.at + done, &buffer)?;
            done += buffer.len() as u64;
        }
        self.at += s.size;
        Ok(Sheet { at: self.at - s.size, ..*s })
    }
    /// Puts what is new on a shelf, together with the sheets at its end that have hardly more on them. `all`: how many there are,
    /// `counts`: how many of these stand on each sheet; the rest is new. `write` brings those from a certain one on.
    pub fn shelve(
        &mut self, shelf: &mut Vec<Sheet>, counts: &mut Vec<usize>, all: usize, write: impl Fn(usize) -> Vec<u8>,
    ) -> Res {
        let mut from = counts.iter().sum::<usize>();
        if from == all {
            return Ok(());
        }
        let mut plain = write(from);
        while shelf.last().is_some_and(|s| s.plain <= 2 * plain.len() as u64) || shelf.len() >= MOST_SHEETS {
            shelf.pop();
            from -= counts.pop().unwrap();
            plain = write(from);
        }
        let sheet = self.put(&plain)?;
        shelf.add(sheet);
        counts.add(all - from);
        Ok(())
    }
}

impl Book {
    /// Adds a version: writes its list, and what is new of the groups. `items` are in order. `base`: a version that has much in common
    /// with it, and its list.
    pub fn add(
        &mut self, mut v: Edition, items: &[Item], base: Option<(usize, &[Item])>, groups: &[Group],
        scribe: &mut Scribe,
    ) -> Res {
        let list = |gone: &[u32], more: &[Item]| {
            let mut w = ByteWriter::new();
            w.number(gone.len() as u64);
            let mut next = 0;
            for &i in gone {
                w.number(u64::from(i - next));
                next = i + 1;
            }
            Index::write_items(more, &mut w);
            w.into_data()
        };
        v.back = 0;
        let mut plain = Vec::new();
        if let Some((k, old)) = base {
            let (length, before, complete) = self.chain(k);
            let (gone, more) = difference(old, items);
            plain = list(&gone, &heap::gather(more.into_iter().cloned()));
            // Whoever wants a version reads a complete list and all differences since. They stay small together, or a complete one comes
            // again, and so all lists take little more than those would that are complete.
            if length + 1 < LONGEST_CHAIN && before + (plain.len() as u64) < complete / 2 + 1000 {
                v.back = (self.versions.len() - k) as u32;
            }
        }
        if v.back == 0 {
            plain = list(&[], items);
        }
        v.items = scribe.put(&plain)?;
        drop(plain);
        scribe
            .shelve(&mut self.ledger.groups, &mut self.of_groups, groups.len(), |from| write_groups(&groups[from..]))?;
        self.versions.add(v);
        Ok(())
    }
    /// The last thing before a page is written: the list of versions.
    pub fn close(&mut self, scribe: &mut Scribe) -> Res {
        let Self { ledger, versions, of_versions, .. } = self;
        scribe.shelve(&mut ledger.versions, of_versions, versions.len(), |from| {
            Self::write_versions(&versions[from..])
        })?;
        ledger.count += 1;
        (ledger.end, ledger.next_serial) = (scribe.at, scribe.serial);
        Ok(())
    }
    /// Writes all sheets anew, one behind the other from a position on, and lets both pages count that know of them: from then on nobody
    /// needs what lies anywhere else.
    pub fn rewrite(
        &mut self, at: u64, groups: &[Group], file: &Arc<File>, cipher: &Option<Arc<Cipher>>, pool: &Pool,
    ) -> Res {
        let write = |at: u64, data: &[u8]| -> Res { Ok(file.write_at(at, data)?) };
        let serial = self.ledger.next_serial;
        let mut scribe = Scribe { write: &write, cipher: cipher.as_deref(), pool, at, serial };
        for sheet in self.versions.iter_mut().map(|v| &mut v.items).chain(&mut self.ledger.prints) {
            *sheet = scribe.copy(file, sheet)?;
        }
        self.ledger.groups.clear();
        self.of_groups.clear();
        scribe
            .shelve(&mut self.ledger.groups, &mut self.of_groups, groups.len(), |from| write_groups(&groups[from..]))?;
        self.ledger.versions.clear();
        self.of_versions.clear();
        self.close(&mut scribe)?;
        let stop = &StopToken::new();
        turn_page(file, &self.ledger, cipher, Fresh { from: 0, files: &[], pool, stop })?;
        self.ledger.count += 1;
        turn_page(file, &self.ledger, cipher, Fresh { from: u64::MAX, files: &[], pool, stop })
    }
}
fn write_groups(groups: &[Group]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    Index::write_groups(groups, &mut w, LATEST_VERSION);
    w.into_data()
}

/// The header of a new one.
pub fn new_header(header: &mut Header) {
    header.version = LATEST_VERSION;
    header.keeps_versions = true;
    (header.index_at, header.index_size, header.index_check) = (PAGE as u64, PAGE as u64, 0);
}
pub fn is_book(header: &Header) -> bool {
    header.keeps_versions && (header.index_at, header.index_size) == (PAGE as u64, PAGE as u64)
}
