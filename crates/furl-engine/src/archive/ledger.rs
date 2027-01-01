//! Archives that keep versions of what is in them, one for every snapshot.
//!
//! An ordinary archive is written once, and whoever changes it writes another one. This kind grows in place, and whatever comes in
//! between, all versions that were there before are still there:
//!
//! ```text
//!       0  header, like that of every archive; nobody ever writes there again, but see `renew_header`
//!    4096  first page   \  the newer one of these two counts
//!    8192  second page  /
//!   12288  payloads of groups, and sheets, in any order
//! ```
//!
//! A page is a small list of sheets, with a checksum, a number that goes up with every change, and a copy of the header at its end. New data goes behind everything that the
//! current page knows of. When all of it is on the disk for sure, the other page is written, and from then on that one counts. If anything
//! happens before, or to that page while it is being written, the current one still does, and nothing that it knows of has been touched.
//! A page with the count 0 and nothing on it says that nobody has written there so far. A new archive has one where its second state is going to be, so that nobody takes one that is lost for one that never was.
//!
//! What the index is in other archives stands on sheets, which are never changed either: the groups, the versions, for every version a
//! list of its files, mostly as the difference to an earlier version, and fingerprints of what is in the groups. A sheet with little on it is
//! written once more together with what is new, so there are never many of them.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use super::container::{
    Container, FOR_MORE, FOR_PAGES, FOR_SHEETS, HEADER_SIZE, Header, Versions, corrupt, stored_size,
};
use super::crypto::Cipher;
use super::decode::unpack_up_to;
use super::group::pack_in_parts;
use super::index::{Group, Index, Item, LATEST_VERSION, MOST_RAW, SoFar};
use super::io::{File, NOTHING, Refused, changed_meanwhile, is_refusal, nothing_was_changed};
use super::progress::Status;
use super::read::read_back;
use super::same;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::hash_leaf;
use crate::base::heap::{self, Roomy};
use crate::base::pool::Pool;
use crate::base::{Buffer, Fault, Res};
use crate::{Errc, Error, Level, StopToken, VERSION_NUMBER, Version};

/// Of a page, which is not to share anything that a disk writes at once with something else.
pub const PAGE: usize = 4096;
/// Where everything else begins.
pub const FIRST_DATA: u64 = 3 * PAGE as u64;
/// Where the copy of the header lies on a page.
const COPY: usize = PAGE - HEADER_SIZE;
/// On one shelf. Each has at least twice as much on it as the one behind it, so this is more than anybody will ever need, and as many
/// as fit on a page.
pub const MOST_SHEETS: usize = 24;
/// On the shelf behind the others there is only room for so many.
pub const MOST_SCATTERED: usize = 8;
/// No version is told as a difference to one that is told as a difference to one, and so on, so many times.
pub const LONGEST_CHAIN: u32 = 32;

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
    /// Goes up with every change. 0: this is no state, but says that there is none.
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
    /// Fingerprints of pieces that have copies from other groups in them. They came with Furl 1.8 and stand behind everything else on the page, where older ones do not look: these would take such a sheet for damage, and up to 1.7.0
    /// they would not add another version then. An older Furl that changes the archive leaves this shelf out, and the worst that comes of that is a version that takes longer.
    pub scattered: Vec<Sheet>,
    /// Which Furl has written this page, as in `Header`.
    pub program: u32,
}
/// What is authenticated along with a page that is encrypted. `header`: the copy on it. Pages of version 4 have none and say so with a zero. `what`: `FOR_PAGES` or `FOR_MORE`.
fn page_context(what: u64, count: u64, header: Option<&[u8; HEADER_SIZE]>) -> Vec<u64> {
    match header {
        Some(h) => [&[what, count][..], &Header::context(h)].concat(),
        None => vec![what, count, 0],
    }
}
fn write_shelf(shelf: &[Sheet], w: &mut ByteWriter) {
    w.number(shelf.len() as u64);
    shelf.iter().for_each(|s| s.write(w));
}
fn read_shelf(r: &mut ByteReader, most: usize) -> Vec<Sheet> {
    let n = r.number_up_to(most as u64);
    heap::gather((0..n).map(|_| Sheet::read(r)))
}
impl Ledger {
    pub fn new() -> Self {
        Self { next_version: 1, end: FIRST_DATA, ..Default::default() }
    }
    /// Where it is written.
    pub fn place(&self) -> u64 {
        PAGE as u64 * (1 + self.count % 2)
    }
    /// Check, count, size, and what is on it. `header`: as it stands at the beginning of the file. Without it nobody could read anything, least of all if there is a password, whose salt it has. So each
    /// page ends with a copy.
    pub fn page(&self, header: &[u8; HEADER_SIZE], cipher: Option<&Cipher>) -> Res<[u8; PAGE]> {
        let mut w = ByteWriter::new();
        for n in [self.stream, self.held, self.next_version, self.next_serial, self.end] {
            w.number(n);
        }
        for shelf in [&self.versions, &self.groups, &self.prints] {
            write_shelf(shelf, &mut w);
        }
        let mut page = [0; PAGE];
        page[8..16].copy_from_slice(&self.count.to_le_bytes());
        page[COPY..].copy_from_slice(header);
        let mut at = 16;
        // size and content; all of it always fits, see `MOST_SHEETS`
        let mut put = |what: u64, w: ByteWriter| -> Res {
            let mut data = w.into_data();
            if let Some(cipher) = cipher {
                let mut sealed = heap::filled(0, data.len() + Cipher::OVERHEAD);
                cipher.seal(&data, &page_context(what, self.count, Some(header)), &mut sealed)?;
                data = sealed;
            }
            page[at..at + 4].copy_from_slice(&(data.len() as u32).to_le_bytes());
            page[at + 4..at + 4 + data.len()].copy_from_slice(&data);
            at += 4 + data.len();
            Ok(())
        };
        put(FOR_PAGES, w)?;
        if !self.scattered.is_empty() {
            let mut w = ByteWriter::new();
            write_shelf(&self.scattered, &mut w);
            put(FOR_MORE, w)?;
        }
        let check = hash_leaf(&page[8..], 0);
        page[..8].copy_from_slice(&check.to_le_bytes());
        Ok(page)
    }
    /// The counts of both pages in the file. None for one that is not complete.
    fn counts(file: &File) -> Res<[Option<u64>; 2]> {
        let mut pages = [0; 2 * PAGE];
        file.read_at(PAGE as u64, &mut pages)?;
        Ok([0, PAGE].map(|at| {
            let page = &pages[at..at + PAGE];
            let number = |i: usize| u64::from_le_bytes(page[i..i + 8].try_into().unwrap());
            (number(0) == hash_leaf(&page[8..], 0)).then(|| number(8))
        }))
    }
    /// Whether there is a page in the file that is newer than the one with this count, and complete.
    pub fn is_newer(file: &File, count: u64) -> Res<bool> {
        Ok(Self::counts(file)?.into_iter().flatten().any(|x| x > count))
    }
    /// Whether no version has ever been finished in this archive, so that nothing is lost if somebody begins it anew. Only one that lies elsewhere can be like that: it has its name before there is anything in it. A page with zeros on it, or a damaged
    /// one, says nothing of the kind, as long as the file has room for something behind the pages.
    pub fn has_nothing_yet(file: &File) -> Res<bool> {
        Ok(match file.is_made_up().then(|| file.size()).transpose()? {
            None => false,
            Some(0) => true,
            // `begin` has not even come so far
            Some(..FIRST_DATA) => Header::read(file, 0, &Refused::strict()).is_ok_and(|h| h.keeps_versions),
            Some(_) => Self::counts(file)? == [Some(0); 2],
        })
    }
    /// Whether the newest state goes on behind the end of the file. Nobody can tell without the password if there is one.
    pub fn ends_early(file: &File, header: &Header) -> Res<bool> {
        let mut pages = [0; 2 * PAGE];
        if file.read_at(PAGE as u64, &mut pages)? != pages.len() {
            return Ok(true);
        }
        // not before: somebody may be adding a version
        let size = file.size()?;
        if header.encrypted {
            return Ok(false);
        }
        let states: Vec<Self> = heap::gather(
            pages.chunks(PAGE).filter_map(|page| Self::unpack(page, header, None, file.path()).ok().flatten()),
        );
        Ok(states.iter().max_by_key(|x| x.count).is_some_and(|x| x.end > size))
    }
    /// None if this page was never written, or not completely. `header`: that of the archive.
    fn unpack(page: &[u8], header: &Header, cipher: Option<&Cipher>, path: &Path) -> Res<Option<Self>> {
        let number = |i: usize| u64::from_le_bytes(page[i..i + 8].try_into().unwrap());
        let size = number(16) as u32 as usize;
        if page.len() != PAGE || number(0) != hash_leaf(&page[8..], 0) || size > PAGE - 20 {
            return Ok(None);
        }
        let mut data = heap::copy_of(&page[20..20 + size]);
        let count = number(8);
        if let Some(cipher) = cipher {
            let mut plain = heap::filled(0, size.saturating_sub(Cipher::OVERHEAD));
            let copy = page.last_chunk().filter(|h| Header::is_whole(h));
            if !cipher.open(&data, &page_context(FOR_PAGES, count, copy), &mut plain) {
                return Err(Error { code: Errc::WrongPassword, path: path.to_path_buf(), ..Default::default() }.into());
            }
            // The page knows its copy of the header, so that has to be the header, but for the Furl that has written it and for the version: a later one may have been written since. Before that, only a page without a state has the
            // later one.
            if let Some(copy) = copy {
                let own = Header::unpack(copy, path)?;
                let same = Header { version: own.version, program: own.program, ..header.clone() }.pack() == *copy;
                if !same || (own.version > header.version && count != 0) {
                    return Err(corrupt(path));
                }
            }
            data = plain;
        }
        let mut r = ByteReader::new(&data);
        let mut x =
            Self { count, stream: r.number_up_to(MOST_RAW), held: r.number_up_to(MOST_RAW), ..Default::default() };
        (x.next_version, x.next_serial, x.end) =
            (r.number_up_to(u32::MAX.into()), r.number(), r.number_up_to(MOST_RAW));
        for shelf in [&mut x.versions, &mut x.groups, &mut x.prints] {
            *shelf = read_shelf(&mut r, MOST_SHEETS);
        }
        let is_right = r.ok() && r.at_end() && (count != 0 || x == Self::new());
        let copy = page.last_chunk().filter(|h| Header::is_whole(h));
        if count != 0 {
            let more = page[..COPY].get(20 + size..).unwrap_or_default();
            x.scattered = Self::unpack_more(more, &page_context(FOR_MORE, count, copy), cipher);
        }
        x.program = copy.and_then(|h| Header::unpack(h, path).ok()).map_or(0, |h| h.program);
        Ok(is_right.then_some(x))
    }
    /// The shelf behind the others. Nobody needs it to read the archive, so if it is not as it should be there is nothing on it.
    fn unpack_more(page: &[u8], context: &[u64], cipher: Option<&Cipher>) -> Vec<Sheet> {
        let look = || {
            let (size, rest) = page.split_first_chunk::<4>()?;
            let mut data = heap::copy_of(rest.get(..u32::from_le_bytes(*size) as usize)?);
            if let Some(cipher) = cipher {
                let mut plain = heap::filled(0, data.len().checked_sub(Cipher::OVERHEAD)?);
                cipher.open(&data, context, &mut plain).then_some(())?;
                data = plain;
            }
            let mut r = ByteReader::new(&data);
            let shelf = read_shelf(&mut r, MOST_SCATTERED);
            (r.ok() && r.at_end()).then_some(shelf)
        };
        look().unwrap_or_default()
    }
    /// What stands on the pages, the newer one first, and whether there was, or may have been, a still newer one that nobody can read.
    fn read(
        pages: &[u8; 2 * PAGE], file: &File, start: u64, file_size: u64, header: &Header, cipher: Option<&Cipher>,
    ) -> Res<(Vec<Self>, bool)> {
        let (mut all, mut fault) = (Vec::new(), None);
        // A page whose checksum is wrong cannot be read. If one is complete, but cannot be opened, or stands where one with its count does not belong, that is no accident: somebody has changed the file, and nobody can
        // say what the newest state was.
        let (mut broken, mut is_changed, mut empty) = ([false; 2], false, 0);
        for (i, page) in pages.chunks(PAGE).enumerate() {
            match Self::unpack(page, header, cipher, file.path()) {
                // nobody has written there so far, and nobody can go back to that
                Ok(Some(x)) if x.count == 0 => empty += 1,
                Ok(Some(x)) => {
                    is_changed |= x.place() != ((1 + i) * PAGE) as u64;
                    all.push((x, i));
                }
                Ok(None) => broken[i] = true,
                Err(e) => (is_changed, fault) = (true, Some(e)),
            }
        }
        all.sort_by_key(|(x, _)| core::cmp::Reverse(x.count));
        let Some((newest, right)) = all.first() else {
            // the password is right if it has opened a page
            return Err(match (empty, fault) {
                (2, _) => nothing_yet(file.path()),
                (0, Some(fault)) => fault,
                _ => corrupt(file.path()),
            });
        };
        // Of a page that cannot be read it matters whether it was the newer one. If its count is the next one, it was. Otherwise the file tells: what is new
        // goes behind all that the page before knows of. If there is nothing, only the older page is damaged, which nobody needs any more. In an archive of version 4 it may never have been written: there were zeros
        // until the second state came, and whether that is lost or was never finished nobody can tell.
        let goes_on = file_size.saturating_sub(start) > newest.end;
        let count = u64::from_le_bytes(pages[(1 - right) * PAGE + 8..][..8].try_into().unwrap());
        let is_next = count == newest.count.wrapping_add(1);
        let is_newer = is_changed || broken[1 - right] && (is_next || goes_on);
        Ok((all.into_iter().map(|x| x.0).collect(), is_newer))
    }
}
/// Cuts an archive to the size that it had if nothing has come of what was written behind it. That can end in many ways, also in the middle
/// of a page or by unwinding, and whoever cuts off what a page knows of has destroyed the archive. So the file itself has to say.
pub struct Undo {
    file: Arc<File>,
    /// Where it ends then.
    pub size: u64,
    count: u64,
}
impl Undo {
    /// None if there is a newer state that nobody can read: what is left of it tells that there was one.
    pub fn new(file: &Arc<File>, before: &Book) -> Option<Self> {
        let Ledger { end: size, count, .. } = before.ledger;
        before.lost.is_none().then(|| Self { file: file.clone(), size, count })
    }
}
impl Drop for Undo {
    fn drop(&mut self) {
        // if nobody can tell, there may be one
        if Ledger::is_newer(&self.file, self.count).is_ok_and(|is_newer| !is_newer) {
            // Nobody has to rely on it: the next version goes there, whatever there is.
            let _ = self.file.set_size(self.size);
        }
    }
}
/// What to say about an archive in which nobody has finished a version so far, see `Ledger::has_nothing_yet`.
pub fn nothing_yet(path: &Path) -> Fault {
    Error::new(Errc::InvalidArgument, crate::NO_VERSION_YET, path).into()
}
/// What to say if the new state is not as it should be.
pub fn mistake(path: &Path) -> Fault {
    let what = crate::NOT_READ_BACK;
    Error::new(Errc::Io, what, path).into()
}
/// What nobody has read so far in a state that is going to count.
pub struct Fresh<'a> {
    /// Sheets that begin there or behind.
    pub from: u64,
    pub files: &'a [Item],
    pub pool: &'a Pool,
    pub stop: &'a StopToken,
    /// Who shows how far that is.
    pub status: Option<&'a Status>,
    /// The state before this one is the newest that there has been. So if there is a newer page all the same, somebody else has written it meanwhile.
    pub is_next: bool,
}
/// So large can an archive that lies elsewhere be if all of it is to be read to find out what is wrong. Through a network that could take hours.
const QUICKLY_READ: u64 = 2 << 30;
/// Makes a page the one that counts. Everything that it knows of has been written by then: somebody reads what is fresh, because after that
/// there is no way back.
pub fn turn_page(file: &Arc<File>, ledger: &Ledger, cipher: &Option<Arc<Cipher>>, fresh: Fresh) -> Res {
    let mut header = Header::read(file, 0, &Refused::strict())?;
    if header.version != LATEST_VERSION {
        (header.version, header.program) = (LATEST_VERSION, VERSION_NUMBER);
    }
    // The header stays what it is, and the copy on the page says who has written that.
    let copy = Header { program: VERSION_NUMBER, ..header.clone() }.pack();
    let own = Header::unpack(&copy, file.path())?;
    let (header, page) = (header.pack(), ledger.page(&copy, cipher.as_deref())?);
    // Every number on a page has a limit. Only a page that was wrong before leads beyond it, and nobody could read this one: the state before would count again, without a word.
    let there = Ledger::unpack(&page, &own, cipher.as_deref(), file.path())?;
    if there != Some(Ledger { program: VERSION_NUMBER, ..ledger.clone() }) {
        return Err(corrupt(file.path()));
    }
    let look = || {
        let c = Container::of_ledger(file, Header::default(), ledger, cipher)?;
        let versions = &c.book.as_ref().unwrap().versions;
        if let Some(k) = versions.len().checked_sub(1) {
            c.items_of(k)?;
        }
        // the other shelves have been read to come so far
        let sheets = versions.iter().map(|v| &v.items);
        for s in sheets.chain(&ledger.prints).chain(&ledger.scattered).filter(|s| s.at >= fresh.from) {
            c.read_sheet(s)?;
        }
        if fresh.files.is_empty() { Ok(()) } else { read_back(&c, fresh.files, fresh.pool, fresh.stop, fresh.status) }
    };
    if let Err(e) = look() {
        return Err(if !matches!(e, Fault::Damaged) {
            e
        } else if (!file.is_made_up() || ledger.end <= QUICKLY_READ) && is_damaged(file, cipher, &fresh) {
            corrupt(file.path())
        } else {
            mistake(file.path())
        });
    }
    file.flush()?;
    // Nobody else can write to it as long as it is open here. But if it lies elsewhere, this PC does not see to that, and what others have written would be lost.
    if fresh.is_next && Ledger::is_newer(file, ledger.count - 1).map_err(nothing_was_changed)? {
        return Err(changed_meanwhile(file.path()).into());
    }
    renew_header(file, &header, ledger.place(), cipher.as_deref())?;
    file.write_at(ledger.place(), &page)?;
    file.flush()?;
    let mut there = [0; PAGE];
    if file.read_at(ledger.place(), &mut there)? == PAGE && there == page { Ok(()) } else { Err(mistake(file.path())) }
}

/// Whether what counts so far cannot be read either: what is new may be made of that. Takes long, so only when something is wrong.
fn is_damaged(file: &Arc<File>, cipher: &Option<Arc<Cipher>>, fresh: &Fresh) -> bool {
    // a new archive has nothing that could have been damaged before
    let Ok(header) = Header::read(file, 0, &Refused::together()) else { return false };
    let Ok(file_size) = file.size() else { return false };
    let pages = read_pages(file, 0, &Refused::together());
    if pages.and_then(|pages| Ledger::read(&pages, file, 0, file_size, &header, cipher.as_deref())).is_err() {
        return false;
    }
    let look = || {
        let index = Index::default();
        let (file, cipher) = (file.clone(), cipher.clone());
        let (versions, refused) = (Some(&VERSIONS), Refused::together());
        let mut c = Container { file, start: 0, header, file_size, cipher, index, book: None, versions, refused };
        c.open_book(None)?;
        // that a still newer state is lost is known, and no reason why this one could not be read
        c.book.as_mut().unwrap().lost = None;
        let ledger = &c.book.as_ref().unwrap().ledger;
        for s in ledger.prints.iter().chain(&ledger.scattered) {
            c.read_sheet(s)?;
        }
        read_back(&c, &c.all_files()?, fresh.pool, fresh.stop, None)
    };
    look()
        .is_err_and(|e: Fault| matches!(&e, Fault::Damaged) || matches!(&e, Fault::Error(e) if e.code == Errc::Corrupt))
}

/// An older Furl takes what a newer one has added for damage: it goes on from the page before, and the next time it writes over all that is new. So an archive says that it takes a newer one before
/// anything new counts. That is the only time that somebody writes to its header: once for a version of the format, and if it was damaged. Should the power fail in the middle of that, there may be
/// nothing left of it. So its copy goes to the disk first, where the next page is to be: nobody needs what is there, and it shares nothing with the header that a disk writes at once. It stands on a page that says
/// that there is no such state so far. Whenever this ends, the archive still is what it was.
fn renew_header(file: &File, header: &[u8; HEADER_SIZE], next_page: u64, cipher: Option<&Cipher>) -> Res {
    let is_at = |at: u64| {
        let mut there = [0; HEADER_SIZE];
        file.read_at(at, &mut there).is_ok_and(|n| n == HEADER_SIZE) && there == *header
    };
    let write = |at: u64, data: &[u8], of_header: usize| -> Res {
        file.write_at(at, data)?;
        file.flush()?;
        if is_at(at + of_header as u64) { Ok(()) } else { Err(mistake(file.path())) }
    };
    if is_at(0) {
        return Ok(());
    }
    // if somebody was interrupted before, it may be the only one
    if !is_at(next_page + COPY as u64) {
        write(next_page, &Ledger::new().page(header, cipher)?, COPY)?;
    }
    write(0, header, 0)
}
/// What stands at the end of the pages, for an archive whose beginning cannot be used. None if there is no such copy, or if this is something else: a page has to be where it belongs, because a file that holds
/// an archive somewhere inside may have such copies as well. If they differ, somebody was about to write the higher version, and then an older Furl must not go on from what the other one says.
pub fn copy_of_header(file: &File, refused: &Refused) -> Option<Res<Header>> {
    let pages = read_pages(file, 0, refused).ok()?;
    let is_page = |(i, page): (usize, &[u8])| {
        let number = |at: usize| u64::from_le_bytes(page[at..at + 8].try_into().unwrap());
        number(0) == hash_leaf(&page[8..], 0) && number(8) % 2 == i as u64
    };
    if !pages.chunks(PAGE).enumerate().any(is_page) {
        return None;
    }
    let mut best: Option<Header> = None;
    let copies = pages.chunks(PAGE).filter_map(|page| page.last_chunk()).filter(|h| Header::is_whole(h));
    for copy in copies {
        match Header::unpack(copy, file.path()) {
            Ok(x) if x.keeps_versions && best.as_ref().is_none_or(|b| b.version < x.version) => best = Some(x),
            Err(Fault::Error(e)) if e.code == Errc::UnsupportedVersion => return Some(Err(Fault::Error(e))),
            _ => {}
        }
    }
    best.map(Ok)
}

/// A version as it stands on a sheet.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Edition {
    pub about: Version,
    pub level: Level,
    /// Which Furl has made it, see `VERSION_NUMBER`. 0: one of those up to 1.5.7, which do not say so.
    pub by: u32,
    /// Every file in there has its own contents, and not those of another one with the same name, size and date. Up to 1.5.6 that could happen if several inputs had such names.
    pub proven: bool,
    /// Its files, told as the difference to the version that comes so many before it. 0: all of them.
    pub back: u32,
    pub items: Sheet,
}

/// In the byte with the level, from version 5 of the format on: `Edition::by` follows, and `Edition::proven`.
const WITH_NUMBER: u32 = 128;
const PROVEN: u32 = 64;

/// Everything that an archive knows about its versions.
#[derive(Default)]
pub struct Book {
    pub ledger: Ledger,
    /// From the oldest one on.
    pub versions: Vec<Edition>,
    /// How many of them stand on each sheet, and how many of the groups.
    of_versions: Vec<usize>,
    of_groups: Vec<usize>,
    /// There is a newer state than this one, but nobody can read it.
    pub lost: Option<Lost>,
}

/// Why the newest state of an archive is not to be had.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Lost {
    /// Its page is right, but what that tells of is not there. All of it has been on the disk before the page was written, so this is damage, or a disk that
    /// says that something is written when it is not.
    Damaged,
    /// Its page cannot be read. Either the power went off while that was written, or it is damaged: nothing in the file tells which.
    Unreadable,
}
impl Lost {
    /// For people. `newest`: the number of the last version that is there, 0 if there is none.
    pub fn text(self, newest: u32) -> String {
        match self {
            Lost::Damaged => format!("A newer version is damaged. The latest readable version is {newest}."),
            Lost::Unreadable => {
                let left = match newest {
                    0 => "Furl is using the last readable data.".into(),
                    n => format!("The latest readable version is {n}."),
                };
                format!(
                    "Furl couldn't read the latest changes. The last save may have been interrupted, or the archive may be damaged. {left}"
                )
            }
        }
    }
}

fn refuse(b: bool) -> Res {
    if b { Ok(()) } else { Err(Fault::Damaged) }
}
/// Both pages. One that the disk does not read is as good as damaged, unless somebody wants to change the archive. An error if that goes for both.
fn read_pages(file: &File, start: u64, refused: &Refused) -> Res<[u8; 2 * PAGE]> {
    let mut pages = [0; 2 * PAGE];
    let e = match file.read_at(start + PAGE as u64, &mut pages) {
        Err(e) if is_refusal(e.os_code) => e,
        done => return Ok(done.map(|_| pages)?),
    };
    let mut good = false;
    for (at, page) in (start..).step_by(PAGE).skip(1).zip(pages.chunks_mut(PAGE)) {
        match file.read_at(at, page) {
            Ok(_) => good = true,
            Err(e) => {
                refused.note(at..at + PAGE as u64, e)?;
                page.fill(NOTHING);
            }
        }
    }
    if good { Ok(pages) } else { Err(e.into()) }
}
/// The same for whoever wants to know what counts while somebody may be writing a page: half an old one and half a new one would look like damage. So if one makes no sense, there is a second look after a moment. That is not for what the disk refuses, which can
/// take seconds.
fn settled_pages(file: &File, start: u64, refused: &Refused) -> Res<[u8; 2 * PAGE]> {
    /// To write a page takes much less.
    const MOMENT: Duration = Duration::from_millis(10);
    let makes_sense = |page: &[u8]| {
        let check = u64::from_le_bytes(page[..8].try_into().unwrap());
        // zeros: nobody has written there so far
        check == hash_leaf(&page[8..], 0) || page.iter().all(|x| *x == 0)
    };
    let pages = read_pages(file, start, refused)?;
    if refused.any() || pages.chunks(PAGE).all(makes_sense) {
        return Ok(pages);
    }
    std::thread::sleep(MOMENT);
    read_pages(file, start, refused)
}
/// Reads a sheet and unpacks what is on it. If the disk does not, that is damage like any other.
fn read_sheet(file: &File, start: u64, s: &Sheet, cipher: Option<&Cipher>, refused: &Refused) -> Res<Vec<u8>> {
    let mut stored = Buffer::<u8>::with_size(usize::try_from(s.size).map_err(|_| Fault::Damaged)?);
    let n = refused.read(file, start + s.at, &mut stored, true, &StopToken::new())?;
    refuse(n == stored.len() && hash_leaf(&stored, 0) == s.check)?;
    if let Some(cipher) = cipher {
        let mut plain = Buffer::<u8>::with_size(n.checked_sub(Cipher::OVERHEAD).ok_or(Fault::Damaged)?);
        refuse(cipher.open(&stored, &[FOR_SHEETS, s.serial], &mut plain))?;
        stored = plain;
    }
    unpack_up_to(&stored, s.plain)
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
        mut ledger: Ledger, file: &File, start: u64, file_size: u64, cipher: Option<&Cipher>, refused: &Refused,
        index: &mut Index,
    ) -> Res<Self> {
        let mut book = Self::default();
        refuse(ledger.end >= FIRST_DATA && ledger.end <= file_size - start)?;
        // before anybody asks for the memory
        let end = ledger.end;
        let is_there = |s: &Sheet| s.at >= FIRST_DATA && s.at.saturating_add(s.size) <= end;
        refuse([&ledger.versions, &ledger.groups, &ledger.prints].into_iter().flatten().all(is_there))?;
        ledger.scattered.retain(is_there);
        for sheet in &ledger.versions {
            let data = read_sheet(file, start, sheet, cipher, refused)?;
            let before = book.versions.len();
            refuse(book.parse_versions(&data, ledger.next_version).is_some())?;
            book.of_versions.add(book.versions.len() - before);
        }
        let mut so_far = SoFar::anywhere();
        for sheet in &ledger.groups {
            let data = read_sheet(file, start, sheet, cipher, refused)?;
            let before = index.groups.len();
            refuse(index.read_groups(&data, ledger.end, LATEST_VERSION, &mut so_far).is_some())?;
            book.of_groups.add(index.groups.len() - before);
        }
        let last = index.groups.last();
        refuse(last.is_none_or(|g| g.end() <= ledger.stream && g.held_end() <= ledger.held))?;
        book.ledger = ledger;
        // Nothing is there twice, or a small archive could hold any amount of work.
        let is_twice = |used: &[(u64, u64)]| used.windows(2).any(|x| x[0].1 > x[1].0);
        let mut used = book.used(&index.groups, cipher.is_some());
        if is_twice(&used) && !book.ledger.scattered.is_empty() {
            // nobody needs these to read the archive
            book.ledger.scattered.clear();
            used = book.used(&index.groups, cipher.is_some());
        }
        refuse(!is_twice(&used))?;
        refuse(used.first().is_none_or(|x| x.0 >= FIRST_DATA) && used.last().is_none_or(|x| x.1 <= book.ledger.end))?;
        Ok(book)
    }
    /// Everything in the file that belongs to something, sorted: beginnings and ends.
    pub fn used(&self, groups: &[Group], encrypted: bool) -> Vec<(u64, u64)> {
        let sheets = [&self.ledger.versions, &self.ledger.groups, &self.ledger.prints, &self.ledger.scattered];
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
            let how = if v.by != 0 { WITH_NUMBER | u32::from(v.proven) * PROVEN } else { 0 };
            w.byte(v.level as u32 | how);
            if v.by != 0 {
                w.number(v.by.into());
            }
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
            let (created, how) = (r.fixed64(), u32::from(r.byte()));
            let level = *Level::ALL.get((how & !(PROVEN | WITH_NUMBER)) as usize)?;
            let (has_number, proven) = (how & WITH_NUMBER != 0, how & PROVEN != 0);
            let by = if has_number { r.number_up_to(u32::MAX.into()) as u32 } else { 0 };
            check((by != 0) == has_number && (has_number || !proven))?;
            let comment = String::from_utf8_lossy(r.sized()).into_owned();
            let mut small = || r.number_up_to(u32::MAX.into());
            let (files, folders) = (small() as u32, small() as u32);
            let (bytes, read, added) = (r.number_up_to(MOST_RAW), r.number_up_to(MOST_RAW), r.number_up_to(MOST_RAW));
            let left_out = r.number_up_to(u32::MAX.into()) as u32;
            let back = r.number_up_to(self.versions.len() as u64) as u32;
            let items = Sheet::read(&mut r);
            let about = Version { number, created, comment, files, folders, bytes, read, added, left_out };
            self.versions.add(Edition { about, level, by, proven, back, items });
        }
        check(r.ok() && r.at_end())
    }

    /// What to say if there is a newer state that nobody can read.
    pub fn why_lost(&self) -> Option<String> {
        self.lost.map(|lost| lost.text(self.versions.last().map_or(0, |v| v.about.number)))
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
    pub fn chain(&self, k: usize) -> (u32, u64, u64) {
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

pub static VERSIONS: Versions =
    Versions { open: Container::open_book, all_files: Container::all_files, same: same::among };
/// For the server of Furl Backup, which has to decide what may count in the archives that other PCs send it. These have no password.
impl Container {
    /// The newest state that can be read, without the files of its versions, and whether there was, or may have been, a newer one. Everybody else goes on from the older one then. The server has to know: what is added next lies over the newer
    /// one, and perhaps there is a way to get that back. `size`: where the file ends, but for what somebody is adding just now.
    pub fn newest(file: &Arc<File>, size: u64) -> Res<(Self, bool)> {
        let (path, mut front) = (file.path(), [0; HEADER_SIZE]);
        let n = file.read_at(0, &mut front)?;
        let header = Header::unpack(&front[..n], path)?;
        // Whoever adds version 6 of the format has the server write the header, see `renew_header`: nobody else may write there.
        if !header.keeps_versions || header.version != LATEST_VERSION {
            let detail = "The backup server can't add to this archive. It has no versions, or it's from another version of Furl.";
            return Err(Error::new(Errc::Unsupported, detail, path).into());
        }
        if header.encrypted {
            let detail = "This archive has a password, so the backup server can't check what is added to it.";
            return Err(Error::new(Errc::Unsupported, detail, path).into());
        }
        let counts = Ledger::counts(file)?;
        let (ledger, is_lost) = match counts {
            [Some(0), Some(0)] => (Ledger::new(), false),
            // somebody was writing the first version
            [Some(0), None] | [None, Some(0)] => (Ledger::new(), true),
            _ => {
                let pages = settled_pages(file, 0, &Refused::strict())?;
                let (mut all, is_lost) = Ledger::read(&pages, file, 0, size, &header, None)?;
                (all.swap_remove(0), is_lost)
            }
        };
        // A page that is complete and stands in the place of the other one: that is no accident, and nobody can say what was there.
        refuse(counts.iter().zip(0..).all(|(count, i)| count.is_none_or(|x| x == 0 || x % 2 == i)))?;
        Ok((Self::of_ledger(file, header, &ledger, &None)?, is_lost))
    }
    /// What a page tells of, whether it stands in the file or not, and whether it may count or not. The files of its versions come later (`items_of`).
    pub fn of_ledger(file: &Arc<File>, header: Header, ledger: &Ledger, cipher: &Option<Arc<Cipher>>) -> Res<Self> {
        let (mut index, file_size, refused) = (Index::default(), file.size()?, Refused::strict());
        let book = Book::open(ledger.clone(), file, 0, file_size, cipher.as_deref(), &refused, &mut index)?;
        let (file, cipher, book, versions) = (file.clone(), cipher.clone(), Some(Box::new(book)), Some(&VERSIONS));
        Ok(Self { file, start: 0, header, file_size, cipher, index, book, versions, refused })
    }
}
impl Ledger {
    /// What stands on a page that somebody else has made, for an archive with this header. None if Furl would write anything else for it, to the last bit: what this Furl passes over may mean something to another one, and the copy of
    /// the header counts as soon as the header itself is damaged.
    pub fn of_page(page: &[u8; PAGE], header: &Header, path: &Path) -> Res<Option<Self>> {
        let Some(x) = Self::unpack(page, header, None, path)? else { return Ok(None) };
        let copy = Header { program: x.program, ..header.clone() }.pack();
        Ok((x.page(&copy, None)? == *page).then_some(x))
    }
}
impl Container {
    /// What comes behind the header of an archive that keeps versions: its groups, and the files of one version. `which`: its number,
    /// `None` for the latest one.
    pub fn open_book(&mut self, which: Option<u32>) -> Res {
        let (cipher, path) = (self.cipher.as_deref(), self.file.path());
        let damaged = |e: Fault| if matches!(e, Fault::Damaged) { corrupt(path) } else { e };
        let mut open = Err(corrupt(path));
        let refused = &self.refused;
        // Others may add a version just now. All that a page tells of was there before it, so the size is large enough if it is asked for after that.
        let pages = settled_pages(&self.file, self.start, refused)?;
        self.file_size = self.file.size()?;
        let (ledgers, broken) = Ledger::read(&pages, &self.file, self.start, self.file_size, &self.header, cipher)?;
        let claimed = ledgers[0].next_version;
        for (i, ledger) in ledgers.into_iter().enumerate() {
            let mut index = Index::default();
            open = Book::open(ledger, &self.file, self.start, self.file_size, cipher, &self.refused, &mut index)
                .map(|book| (book, index));
            match &mut open {
                Err(Fault::Damaged) => continue,
                Ok((book, _)) => {
                    book.lost = match i {
                        0 => broken.then_some(Lost::Unreadable),
                        _ => Some(Lost::Damaged),
                    };
                    // No number is ever given to another version, not even that of a lost one. A change adds one at most, whatever its page claims.
                    let next = &mut book.ledger.next_version;
                    let had_one = broken || claimed > *next;
                    *next = (*next + u64::from(had_one)).min(u32::MAX.into());
                }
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
        if let Some(why) = book.why_lost() {
            return Err(Error::new(Errc::Corrupt, why, self.file.path()).into());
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
    /// What stands on the sheet of number k in the list of versions: the files that the list has not which it builds upon, or all of them if it builds upon none.
    pub fn new_in(&self, k: usize) -> Res<Vec<Item>> {
        let sheet = &self.book.as_ref().unwrap().versions[k].items;
        let data = self.read_sheet(sheet)?;
        let mut r = ByteReader::new(&data);
        for _ in 0..r.number_up_to(data.len() as u64) {
            r.number_up_to(u32::MAX.into());
        }
        if !r.ok() {
            return Err(Fault::Damaged);
        }
        Index::read_items(&self.index.groups, r.rest(), sheet.size)
    }
    /// Applies the differences on a sheet to a list.
    pub fn go_on(&self, mut items: Vec<Item>, sheet: &Sheet) -> Res<Vec<Item>> {
        let data = self.read_sheet(sheet)?;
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
            r.ok().then(|| r.rest())
        };
        let more = Index::read_items(&self.index.groups, parse().ok_or(Fault::Damaged)?, sheet.size)?;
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
        read_sheet(&self.file, self.start, sheet, self.cipher.as_deref(), &self.refused)
    }
}

/// The next number. Nobody has ever counted that far, so if there is none the archive is wrong.
fn one_more(number: u64) -> Res<u64> {
    number.checked_add(1).ok_or(Fault::Damaged)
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
            cipher.seal(&stored, &[FOR_SHEETS, self.serial], &mut sealed)?;
            stored = sealed;
        }
        let size = stored.len() as u64;
        let sheet =
            Sheet { at: self.at, size, check: hash_leaf(&stored, 0), serial: self.serial, plain: plain.len() as u64 };
        (self.write)(self.at, &stored)?;
        self.at += size;
        self.serial = one_more(self.serial)?;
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
    /// Puts what is new on a shelf that has room for `most` sheets, together with those at its end that have hardly more on them. `all`: how many there are,
    /// `counts`: how many of these stand on each sheet; the rest is new. `write` brings those from a certain one on.
    pub fn shelve(
        &mut self, shelf: &mut Vec<Sheet>, most: usize, counts: &mut Vec<usize>, all: usize,
        write: impl Fn(usize) -> Vec<u8>,
    ) -> Res {
        let mut from = counts.iter().sum::<usize>();
        if from == all {
            return Ok(());
        }
        let mut plain = write(from);
        while shelf.last().is_some_and(|s| s.plain <= 2 * plain.len() as u64) || shelf.len() >= most {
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
        scribe.shelve(&mut self.ledger.groups, MOST_SHEETS, &mut self.of_groups, groups.len(), |from| {
            write_groups(&groups[from..])
        })?;
        self.versions.add(v);
        Ok(())
    }
    /// The last thing before a page is written: the list of versions.
    pub fn close(&mut self, scribe: &mut Scribe) -> Res {
        let Self { ledger, versions, of_versions, .. } = self;
        scribe.shelve(&mut ledger.versions, MOST_SHEETS, of_versions, versions.len(), |from| {
            Self::write_versions(&versions[from..])
        })?;
        ledger.count = one_more(ledger.count)?;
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
        let sheets = self.versions.iter_mut().map(|v| &mut v.items);
        for sheet in sheets.chain(&mut self.ledger.prints).chain(&mut self.ledger.scattered) {
            *sheet = scribe.copy(file, sheet)?;
        }
        self.ledger.groups.clear();
        self.of_groups.clear();
        scribe.shelve(&mut self.ledger.groups, MOST_SHEETS, &mut self.of_groups, groups.len(), |from| {
            write_groups(&groups[from..])
        })?;
        self.ledger.versions.clear();
        self.of_versions.clear();
        self.close(&mut scribe)?;
        let stop = &StopToken::new();
        let fresh = |from| Fresh { from, files: &[], pool, stop, status: None, is_next: false };
        turn_page(file, &self.ledger, cipher, fresh(0))?;
        self.ledger.count = one_more(self.ledger.count)?;
        turn_page(file, &self.ledger, cipher, fresh(u64::MAX))
    }
}
fn write_groups(groups: &[Group]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    Index::write_groups(groups, &mut w, LATEST_VERSION);
    w.into_data()
}

/// Writes the beginning of a new archive that keeps versions, all at once: the header, which it returns, and two pages that say that nothing has come so far. The first version is written over one of them. The other one stays until the second version comes. Before version 5 of the
/// format there were zeros, and nobody could tell a second version whose page is lost from one that never was.
pub fn begin(file: &File, mut header: Header, cipher: Option<&Cipher>) -> Res<Header> {
    (header.version, header.program) = (LATEST_VERSION, VERSION_NUMBER);
    header.keeps_versions = true;
    (header.index_at, header.index_size, header.index_check) = (PAGE as u64, PAGE as u64, 0);
    file.write_at(0, &front_with(&header.pack(), cipher)?)?;
    Ok(header)
}
fn front_with(header: &[u8; HEADER_SIZE], cipher: Option<&Cipher>) -> Res<[u8; FIRST_DATA as usize]> {
    let (page, mut front) = (Ledger::new().page(header, cipher)?, [0; FIRST_DATA as usize]);
    front[..HEADER_SIZE].copy_from_slice(header);
    front[PAGE..].chunks_mut(PAGE).for_each(|x| x.copy_from_slice(&page));
    Ok(front)
}
/// The header of an archive without a password that has this beginning already. A backup server makes it, and lets nobody else write there.
pub fn begun(file: &File) -> Res<Option<Header>> {
    let mut there = [0; FIRST_DATA as usize];
    if file.size()? < FIRST_DATA || file.read_at(0, &mut there)? != there.len() {
        return Ok(None);
    }
    let header = there.first_chunk().unwrap();
    if front_with(header, None)? != there {
        return Ok(None);
    }
    Ok(Header::unpack(header, file.path()).ok().filter(|h| !h.encrypted && h.version == LATEST_VERSION))
}
pub fn is_book(header: &Header) -> bool {
    header.keeps_versions && (header.index_at, header.index_size) == (PAGE as u64, PAGE as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the numbers are, a page has room for as many sheets as there can be, and for the copy of the header.
    #[test]
    fn the_fullest_page() {
        let sheet = Sheet { at: u64::MAX, size: u64::MAX, check: 1, serial: u64::MAX, plain: u64::MAX };
        let shelf = || vec![sheet; MOST_SHEETS];
        let (n, versions, groups, prints) = (u64::MAX, shelf(), shelf(), shelf());
        let (count, stream, held, next_version, next_serial, end) = (n, n, n, n, n, n);
        let scattered = vec![sheet; MOST_SCATTERED];
        let ledger = Ledger {
            count,
            stream,
            held,
            next_version,
            next_serial,
            end,
            versions,
            groups,
            prints,
            scattered,
            program: 0,
        };
        let (header, cipher) = (Header::default().pack(), Cipher::new("secret", &[0; Cipher::SALT], 1).ok());
        for cipher in [None, cipher.as_ref()] {
            let page = ledger.page(&header, cipher).ok().unwrap();
            let size = |at: usize| u32::from_le_bytes(page[at..at + 4].try_into().unwrap()) as usize;
            let more = 20 + size(16);
            assert!(size(more) != 0 && more + 4 + size(more) <= COPY);
            assert_eq!(page[COPY..], header);
        }
    }

    /// A Furl that knows nothing of what stands behind the rest of a page finds the same there as ever. Whatever stands there, and however little sense it makes, nobody loses an archive because of it.
    #[test]
    fn what_stands_behind_the_rest() {
        let sheet = |n: u64| Sheet { at: 10_000 * n, size: 100 * n, check: n, serial: n, plain: 300 * n };
        let header = Header::default();
        let program = header.program;
        let (count, stream, held, next_version, next_serial, end) = (7, 5, 6, 4, 9, 99_999);
        let numbers = Ledger { count, stream, held, next_version, next_serial, end, program, ..Default::default() };
        let old = Ledger { versions: vec![sheet(2)], groups: vec![sheet(3)], prints: vec![sheet(4)], ..numbers };
        let new = Ledger { scattered: vec![sheet(5), sheet(6)], ..old.clone() };
        let (copy, cipher) = (header.pack(), Cipher::new("secret", &[0; Cipher::SALT], 1).ok());
        let unpack = |page: &mut [u8; PAGE], cipher: Option<&Cipher>| {
            let check = hash_leaf(&page[8..], 0);
            page[..8].copy_from_slice(&check.to_le_bytes());
            Ledger::unpack(page, &header, cipher, Path::new("a.furl"))
        };
        for cipher in [None, cipher.as_ref()] {
            let [mut before, mut page] = [&old, &new].map(|x| x.page(&copy, cipher).ok().unwrap());
            let size = |page: &[u8], at: usize| u32::from_le_bytes(page[at..at + 4].try_into().unwrap()) as usize;
            let more = 20 + size(&page, 16);
            assert!(before[more..COPY].iter().all(|x| *x == 0));
            assert!(cipher.is_some() || before[8..more] == page[8..more]);
            assert_eq!(unpack(&mut before, cipher).ok().unwrap().as_ref(), Some(&old));
            assert_eq!(unpack(&mut page, cipher).ok().unwrap().as_ref(), Some(&new));
            // every byte wrong, one by one, and every size that there can be
            let with = |change: &dyn Fn(&mut [u8; PAGE])| {
                let mut page = page;
                change(&mut page);
                unpack(&mut page, cipher).ok().unwrap()
            };
            for at in more..more + 4 + size(&page, more) + 5 {
                let mut found = with(&|page| page[at] ^= 0x55).unwrap();
                assert!(cipher.is_none() || found.scattered.is_empty() || at >= more + 4 + size(&page, more));
                found.scattered.clear();
                assert_eq!(found, old, "byte {at}");
            }
            for size in (0..PAGE as u32 + 10).chain([u32::MAX, u32::MAX - 3, 1 << 31]) {
                let found = with(&|page| page[more..more + 4].copy_from_slice(&size.to_le_bytes())).unwrap();
                assert!(found == new || found == old, "{size} bytes");
            }
        }
        // the first size as well: that makes it another page, or none, but nobody may fall over it
        for size in 0..PAGE as u32 + 10 {
            let mut page = new.page(&copy, None).ok().unwrap();
            page[16..20].copy_from_slice(&size.to_le_bytes());
            assert!(unpack(&mut page, None).ok().unwrap().is_none_or(|x| x == new), "{size} bytes");
        }
    }
}
