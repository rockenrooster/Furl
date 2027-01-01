//! ZPAQ archives, those of zpaq and those of zpaqfranz. Most of them keep versions (`journal`), and older ones are just files one behind the other (`stream`).
//!
//! Blocks do not depend on each other, so as many are unpacked at the same time as there are threads and memory for. They can take anything from nothing to gigabytes, and say so in front.
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::catalog::{Catalog, Outcome, may_lack, name_without_ending};
use super::reader::{plain_path, tidy_name};
use super::volumes::Known;
use crate::archive::attributes::is_link;
use crate::archive::contents::{Contents, Kind, Listing, Request};
use crate::archive::group::Job;
use crate::archive::index::{Item, MOST_RAW};
use crate::archive::io::{HAS_LINKS, text_from_outside};
use crate::archive::same::Content;
use crate::base::heap::{self, Roomy};
use crate::base::memory::{available, left_to_ask_for};
use crate::base::pool::{Priority, cancel_point, lock, works_for};
use crate::base::sha1::{Stream, sha1};
use crate::base::{Buffer, Fault, Res, trace};
use crate::codec::zpaq::Reader;
use crate::{ArchiveInfo, Errc, Error, Format, MethodShare, Same, StopToken, Version};
use journal::{AT_A_TIME, Journal, Record, What};
use parts::Read;
use stream::Streamed;
use whole::Whole;

mod journal;
mod parts;
mod same;
mod stream;
mod whole;

pub use crate::codec::zpaq::is_beginning;
/// zpaqfranz has an encryption of its own, which makes another kind of file of an archive.
pub fn is_locked_by_zpaqfranz(head: &[u8]) -> bool {
    head.starts_with(b"FRANZEN\x1a") || head.starts_with(b"FRENZEN\x1a")
}

enum Inside {
    Journal(Journal),
    Stream(Streamed),
}
pub struct ZpaqArchive {
    pub catalog: Catalog,
    whole: Whole,
    known: Arc<Known>,
    inside: Inside,
    /// All files that it lies in.
    parts: Vec<PathBuf>,
    /// Of the archive itself. What is listed can still be had.
    damage: Option<Error>,
    /// See `Read::lack`.
    lack: String,
    /// Nobody has asked for a certain version, so a test is about all of them.
    all_versions: bool,
}

/// `version`: if not the latest one is wanted.
pub fn open(
    path: &Path, password: &str, version: Option<u32>, known: &Arc<Known>, stop: &StopToken,
) -> Res<Contents<ZpaqArchive>> {
    works_for(stop);
    let Read { whole, inside, parts, flaw, lack } = parts::read(path, password, known, stop)?;
    let is_index = matches!(&inside, Inside::Journal(j) if j.is_index);
    let mut info = ArchiveInfo {
        format: Format::Other,
        format_name: "ZPAQ".into(),
        can_change: false,
        encrypted: whole.is_encrypted(),
        bytes_packed: whole.size(),
        flaw,
        ..Default::default()
    };
    let mut catalog = Catalog::default();
    match &inside {
        Inside::Journal(journal) => list_journal(journal, version, &mut info, &mut catalog)?,
        Inside::Stream(all) => {
            if let Some(n) = version {
                let detail = format!("Can't open version {n}. This archive has no version history.");
                return Err(Error::new(Errc::InvalidArgument, detail, path).into());
            }
            if all.files.is_empty() && all.is_damaged {
                return Err(Fault::Damaged);
            }
            info.has_checksums = all.has_sums;
            info.damaged = all.is_damaged;
            let share = if all.files.is_empty() { 0.0 } else { whole.size() as f64 };
            let total: f64 = all.files.iter().map(|f| f.size as f64).sum();
            for (i, file) in all.files.iter().enumerate() {
                let name = match &file.name[..] {
                    [] => name_without_ending(path),
                    // old ones for Windows have the other kind of slash
                    name => text_of(&heap::gather(name.iter().map(|&b| if b == b'\\' { b'/' } else { b }))),
                };
                let item = Item {
                    folder: name.ends_with('/'),
                    size: file.size,
                    modified: file.modified,
                    attributes: file.attributes.unwrap_or(0),
                    start: i as u64 + 1,
                    ..Default::default()
                };
                let packed = if total > 0.0 { file.size as f64 * share / total } else { 0.0 };
                catalog.add(&name, false, item, (packed + 0.5) as u64)?;
            }
        }
    }
    let is_damaged = info.damaged || !lack.is_empty() && !is_index;
    info.damaged = is_damaged || !info.flaw.is_empty();
    catalog.finish();
    let mut list = Listing::new(path.to_path_buf(), core::mem::take(&mut catalog.items), info)?;
    for (e, &i) in list.entries.iter_mut().zip(&list.order) {
        e.packed = catalog.packed[i as usize];
    }
    let (packed, name) = (list.info.bytes_packed, list.info.format_name.clone());
    list.info.methods.push(MethodShare { name, bytes_in: list.info.bytes_unpacked, bytes_packed: packed });
    // whoever asks for a certain version does not miss a newer one
    let is_missed = list.info.damaged && (version.is_none() || is_damaged);
    let why = if list.info.flaw.is_empty() { &lack } else { &list.info.flaw };
    let damage = is_missed.then(|| Error::new(Errc::Corrupt, why, path));
    let kind = ZpaqArchive {
        catalog,
        whole,
        known: known.clone(),
        inside,
        parts,
        damage,
        lack,
        all_versions: version.is_none(),
    };
    Ok(Contents { list, kind })
}
/// What a record is called, for people. None for what no file is: Windows can keep notes about a file beside its contents, and zpaq takes them along as files of their own. The one about where a file comes from means nothing on another PC.
fn shown_name(name: &[u8]) -> Option<String> {
    let name = name
        .strip_suffix(b":$DATA")
        .map_or(Some(name), |rest| if rest.ends_with(b":Zone.Identifier") { None } else { Some(rest) })?;
    Some(text_of(name))
}
/// zpaq for Windows writes an emoji, and whatever else is beyond 16 bits, as two halves with three bytes each.
fn text_of(name: &[u8]) -> String {
    let (mut whole, mut rest) = (Vec::new(), name);
    let is_split = |b: &[u8]| matches!(b, [0xed, 0xa0..0xb0, 0x80..0xc0, 0xed, 0xb0..0xc0, 0x80..0xc0]);
    while let Some(at) = rest.windows(6).position(is_split) {
        let half = |at: usize| u32::from(rest[at + 1] & 15) << 6 | u32::from(rest[at + 2] & 63);
        let c = char::from_u32(0x10000 + (half(at) << 10 | half(at + 3))).unwrap_or_default();
        whole.add_all(&rest[..at]);
        whole.add_all(c.encode_utf8(&mut [0; 4]).as_bytes());
        rest = &rest[at + 6..];
    }
    whole.add_all(rest);
    text_from_outside(&whole)
}
fn list_journal(journal: &Journal, version: Option<u32>, info: &mut ArchiveInfo, catalog: &mut Catalog) -> Res {
    let last = journal.versions.len() as u32;
    let number = version.unwrap_or(last);
    if version.is_some() && !(1..=last).contains(&number) {
        let detail = format!("There is no version {number} in this archive.");
        return Err(Error::new(Errc::InvalidArgument, detail, "").into());
    }
    if last == 0 && (journal.is_cut || journal.is_damaged) {
        return Err(Fault::Damaged);
    }
    // what is wrong with a later version does not concern this one
    info.damaged = journal.is_damaged && journal.first_damaged < number.max(1) as usize;
    if journal.is_cut && info.flaw.is_empty() {
        info.flaw = format!(
            "This archive ends too early, so a newer version is incomplete. The latest readable version is {last}."
        );
    }
    // how much of a block belongs to each of its bytes
    let shares: Vec<f64> = heap::gather(journal.blocks.iter().map(|b| {
        let size: u64 = journal.pieces[b.pieces.clone()].iter().map(|p| u64::from(p.size)).sum();
        if size != 0 { b.packed as f64 / size as f64 } else { 0.0 }
    }));
    let is_shown = |r: &Record| shown_name(journal.name(r)).is_some();
    let mut versions: Vec<Version> = heap::gather(journal.versions.iter().zip(1..).map(|(v, number)| Version {
        number,
        created: v.created,
        comment: v.comment.clone(),
        added: v.packed,
        ..Default::default()
    }));
    // what each version has more than the one before
    let mut changes = heap::filled([0i64; 3], versions.len());
    let state = journal.state_of((number as usize).saturating_sub(1), |r, before| {
        let v = r.version as usize;
        if v >= changes.len() || !is_shown(r) {
            return;
        }
        for (x, by) in [(Some(r).filter(|r| r.what != What::Deleted), 1), (before, -1)] {
            let Some(x) = x else { continue };
            // what nobody can have is refused below, and these numbers only have to stay within bounds until then
            let size = journal.size(x).min(MOST_RAW);
            changes[v][usize::from(x.what == What::Folder)] += by;
            changes[v][2] = changes[v][2].saturating_add(by * size as i64);
            if by == 1 {
                versions[v].read = versions[v].read.saturating_add(size);
            }
        }
    });
    let mut sums = [0i64; 3];
    for (v, change) in versions.iter_mut().zip(&changes) {
        sums.iter_mut().zip(change).for_each(|(sum, x)| *sum = sum.saturating_add(*x));
        (v.files, v.folders, v.bytes) = (sums[0] as u32, sums[1] as u32, sums[2] as u64);
    }
    info.created = versions.first().map_or(0, |v| v.created);
    (info.versions, info.version) = (versions, number);

    let mut used = heap::filled(false, journal.pieces.len());
    let (mut all, mut once) = (0, 0);
    for i in state {
        let r = &journal.records[i as usize];
        let Some(name) = shown_name(journal.name(r)) else { continue };
        let (mut size, mut packed) = (0u64, 0.0);
        for (i, &n) in journal.numbers(r).iter().enumerate() {
            if i % AT_A_TIME == 0 {
                cancel_point();
            }
            let Some((block, k)) = journal.find(n) else { continue };
            let k = journal.blocks[block].pieces.start + k;
            let piece = &journal.pieces[k];
            size += u64::from(piece.size);
            packed += shares[block] * f64::from(piece.size);
            if !core::mem::replace(&mut used[k], true) {
                once += u64::from(piece.size);
            }
        }
        all += size;
        let item = Item {
            folder: r.what == What::Folder,
            size: if r.what == What::Folder { 0 } else { size },
            modified: r.modified,
            attributes: r.attributes,
            start: u64::from(i) + 1,
            ..Default::default()
        };
        catalog.add(&name, false, item, (packed + 0.5) as u64)?;
    }
    info.bytes_deduplicated = all - once;
    Ok(())
}

fn link_error() -> Error {
    Error::new(Errc::Unsupported, "Links and devices are not extracted.", "")
}
fn incomplete() -> Error {
    Error::new(Errc::Corrupt, "Part of this file is missing from the archive.", "")
}

/// Sees to it that blocks do not take more memory together than there is. A single one can always try. And nobody gets too far ahead of the first one that is still at work: what comes behind that may have to wait in memory.
struct Budget {
    most: u64,
    ahead: usize,
    now: Mutex<Now>,
    changed: Condvar,
}
#[derive(Default)]
struct Now {
    next: usize,
    used: u64,
    working: BTreeSet<usize>,
}
/// Somebody who has a block to unpack.
struct Turn<'a> {
    of: &'a Budget,
    number: usize,
    bytes: Cell<u64>,
}
impl Budget {
    fn new(threads: usize) -> Self {
        // Others need some as well, and so do the files that are written.
        let most = (available() / 4 * 3).max(256 << 20);
        Self { most, ahead: 4 * threads.max(1), now: Mutex::default(), changed: Condvar::new() }
    }
    /// The next number, in the order of the archive.
    fn begin(&self) -> Turn<'_> {
        let mut now = lock(&self.now);
        let number = now.next;
        now.next += 1;
        now.working.insert(number);
        Turn { of: self, number, bytes: Cell::new(0) }
    }
}
impl Turn<'_> {
    /// Waits until there is so much memory. An error if this PC does not have it.
    fn take(&self, bytes: u64, stop: &StopToken) -> Res {
        let mut now = lock(&self.of.now);
        loop {
            let is_near = now.working.first().is_none_or(|&first| self.number <= first + self.of.ahead);
            if is_near && (now.used == 0 || now.used.saturating_add(bytes) <= self.of.most) {
                break;
            }
            // Whoever pauses waits without the lock, elsewhere.
            now = self.of.changed.wait_timeout(now, Duration::from_millis(100)).unwrap_or_else(|e| e.into_inner()).0;
            if stop.cancelled() {
                return Err(Fault::Cancelled);
            }
        }
        if now.used == 0 && bytes > left_to_ask_for() {
            let much = bytes.div_ceil(1 << 30);
            let detail = format!("Extracting this file takes {much} GB of memory, more than this PC can provide.");
            return Err(Error::new(Errc::Unsupported, detail, "").into());
        }
        now.used = now.used.saturating_add(bytes);
        self.bytes.set(bytes);
        Ok(())
    }
}
impl Drop for Turn<'_> {
    fn drop(&mut self) {
        let mut now = lock(&self.of.now);
        now.used = now.used.saturating_sub(self.bytes.get());
        now.working.remove(&self.number);
        drop(now);
        self.of.changed.notify_all();
    }
}

/// A stretch of a file that comes from one block.
struct Want {
    block: u32,
    /// Its place in the list of files that somebody wants.
    file: u32,
    /// Its pieces in the block.
    first: u32,
    count: u32,
    /// Where it belongs in the file.
    offset: u64,
}
/// A file on its way.
struct Rest {
    item: u32,
    /// Bytes or segments that are still to come.
    left: AtomicU64,
    is_bad: AtomicBool,
}
impl Rest {
    fn new(item: u32, left: u64) -> Self {
        Self { item, left: AtomicU64::new(left), is_bad: AtomicBool::new(false) }
    }
    /// True for whoever brings the last of it.
    fn has_come(&self, n: u64, good: bool) -> bool {
        if !good {
            self.is_bad.store(true, Ordering::Relaxed);
        }
        self.left.fetch_sub(n, Ordering::AcqRel) == n
    }
    fn is_good(&self) -> bool {
        !self.is_bad.load(Ordering::Relaxed)
    }
}
/// No block of zpaq has more in it.
const MOST_IN_BLOCK: u64 = u32::MAX as u64;
/// With more files than that in a block, threads that have nothing to do help to write them.
const MANY: usize = 16;

impl ZpaqArchive {
    fn decode_pieces(&self, journal: &Journal, list: &Listing, request: Request) -> Res {
        let Request { items, target, job, status, limit } = request;
        let outcome = Outcome::new(target, &list.items, status);
        let most = limit.unwrap_or(u64::MAX);
        let (mut wants, mut files) = (Vec::<Want>::new(), Vec::<Rest>::new());
        for i in items {
            let item = list.item(i);
            if item.folder || !self.has_content(list, i) {
                continue;
            }
            let r = &journal.records[item.start as usize - 1];
            if r.what == What::Link(false) {
                outcome.link(i, link_error())?;
                continue;
            }
            let (begin, mut offset, mut is_whole) = (wants.len(), 0, true);
            for &n in journal.numbers(r) {
                if offset >= most {
                    break;
                }
                let Some((block, piece)) = journal.find(n) else {
                    is_whole = false;
                    break;
                };
                let size = u64::from(journal.pieces[journal.blocks[block].pieces.start + piece].size);
                if size == 0 {
                    continue;
                }
                let (block, piece, file) = (block as u32, piece as u32, files.len() as u32);
                match wants[begin..].last_mut() {
                    Some(last) if last.block == block && last.first + last.count == piece => last.count += 1,
                    _ => wants.add(Want { block, file, first: piece, count: 1, offset }),
                }
                offset += size;
            }
            if is_whole {
                files.add(Rest::new(i, offset));
            } else {
                wants.truncate(begin);
                outcome.refuse(i, incomplete())?;
            }
        }
        if journal.is_index && !wants.is_empty() {
            let detail = "This is only the index of a ZPAQ archive. To extract files, open the archive itself.";
            let detail = if self.lack.is_empty() { detail } else { &self.lack };
            return Err(Error::new(Errc::Unsupported, detail, &list.path).into());
        }
        self.unpack_wanted(journal, wants, &job, |w, size, data| {
            let rest = &files[w.file as usize];
            status.current(&list.item(rest.item).path);
            let end = size.min(most.saturating_sub(w.offset));
            if let Ok(data) = data {
                // `data_stays()` tells that this does not
                unsafe { target.write(rest.item, w.offset, &data[..end as usize]) }?;
            }
            if rest.has_come(size, data.is_ok()) {
                match data {
                    Err(Some(why)) => outcome.refuse(rest.item, why.clone())?,
                    _ => outcome.close(rest.item, rest.is_good())?,
                }
            }
            Ok(())
        })?;
        self.verdict(outcome, limit)
    }
    /// Unpacks what somebody wants, several blocks at the same time. `take` gets each stretch and its size, or why there is none if it is not damaged.
    fn unpack_wanted(
        &self, journal: &Journal, mut wants: Vec<Want>, job: &Job,
        take: impl Fn(&Want, u64, Result<&[u8], Option<&Error>>) -> Res + Sync,
    ) -> Res {
        wants.sort_unstable_by_key(|w| (w.block, w.file, w.offset));
        let mut blocks: Vec<Range<usize>> = Vec::new();
        for (i, w) in wants.iter().enumerate() {
            match blocks.last_mut() {
                Some(range) if wants[range.start].block == w.block => range.end = i + 1,
                _ => blocks.add(i..i + 1),
            }
        }
        let budget = Budget::new(job.pool.size());
        job.pool.each(blocks.len(), Priority::Normal, |_| {
            job.check()?;
            let _span = trace::span("unzpaq");
            let turn = budget.begin();
            let wants = &wants[blocks[turn.number].clone()];
            let size_of = |w: &Want| -> u64 {
                let pieces = &journal.pieces[journal.blocks[w.block as usize].pieces.clone()];
                pieces[w.first as usize..][..w.count as usize].iter().map(|p| u64::from(p.size)).sum()
            };
            // Some blocks take minutes, and whoever waits for one sees how it goes on.
            let (all, told) = (wants.iter().map(size_of).sum::<u64>(), Cell::new(0));
            let tell = |share: f64| {
                let now = ((all as f64 * share) as u64).clamp(told.get(), all);
                job.done(now - told.replace(now));
            };
            let (data, ends, why) = match self.unpack_pieces(journal, wants, &turn, job, &tell) {
                Ok((data, ends)) => (data, ends, None),
                // it cannot be unpacked here, which says nothing about others
                Err(Fault::Error(e)) if e.code == Errc::Unsupported => (Buffer::new(), Vec::new(), Some(*e)),
                Err(fault) => return Err(fault),
            };
            let give = |w: &Want| -> Res {
                let (range, size) = (w.first as usize..(w.first + w.count) as usize, size_of(w));
                let good = why.is_none() && ends[range.clone()].iter().all(|e| e.1);
                let data = if good { Ok(&data[ends[range.start].0..][..size as usize]) } else { Err(why.as_ref()) };
                take(w, size, data)
            };
            if wants.len() < MANY {
                wants.iter().try_for_each(give)?;
            } else {
                job.pool.each(wants.len(), Priority::Urgent, |i| give(&wants[i]))?;
            }
            job.done(all - told.get());
            Ok(())
        })
    }
    /// Whoever tests an archive hears of damage to the archive itself, as far as it concerns the version that is tested. For whoever extracts, `may_lack()` says it.
    fn verdict(&self, outcome: Outcome, limit: Option<u64>) -> Res {
        outcome.verdict(&self.damage, false, limit.is_none())
    }
    /// The content of a block, as far as somebody wants it, and where each of its pieces begins, with whether it is right.
    fn unpack_pieces(
        &self, journal: &Journal, wants: &[Want], turn: &Turn, job: &Job, tell: &dyn Fn(f64),
    ) -> Res<(Buffer<u8>, Vec<(usize, bool)>)> {
        let block = &journal.blocks[wants[0].block as usize];
        let last = wants.iter().map(|w| w.first + w.count).max().unwrap_or(0) as usize;
        let pieces = &journal.pieces[block.pieces.clone()][..last];
        let size: u64 = pieces.iter().map(|p| u64::from(p.size)).sum();
        let mut data = Buffer::<u8>::new();
        if size <= MOST_IN_BLOCK {
            let size = size as usize;
            // whatever comes out before something is wrong may be in order
            match self.read_block(block, size, &mut data, turn, job, tell) {
                Err(fault) if !fault.is_damage() => return Err(fault),
                _ => {}
            }
        }
        let mut wanted = heap::filled(false, last);
        wants.iter().for_each(|w| wanted[w.first as usize..(w.first + w.count) as usize].fill(true));
        let mut at = 0u64;
        let mut ends = heap::list(last);
        for (piece, wanted) in pieces.iter().zip(wanted) {
            let end = at + u64::from(piece.size);
            let good = wanted && end <= data.len() as u64 && sha1(&data[at as usize..end as usize]) == piece.sum;
            ends.push((at as usize, good));
            at = end;
        }
        Ok((data, ends))
    }
    fn read_block(
        &self, block: &journal::Block, size: usize, data: &mut Buffer<u8>, turn: &Turn, job: &Job, tell: &dyn Fn(f64),
    ) -> Res {
        let seen = |at: u64| tell(at.saturating_sub(block.at) as f64 / block.packed.max(1) as f64);
        let stretch = self.whole.stretch(block.at, block.at.saturating_add(block.packed), job.stop);
        let mut r = Reader::new(stretch.telling(&seen));
        if !r.block()? {
            return Err(Fault::Damaged);
        }
        let head = r.segment()?.ok_or(Fault::Damaged)?;
        if !journal::is_data(&head, block.first) {
            return Err(Fault::Damaged);
        }
        if !r.plan().parts.is_empty() {
            r.input.source().in_small_steps();
        }
        let need = r.plan().memory().saturating_add(size as u64).saturating_add(block.packed);
        turn.take(need, job.stop)?;
        let mut is_enough = false;
        let done = r.unpack(&mut |some| {
            let there = data.len();
            let n = some.len().min(size - there);
            // sizes come from the archive, so nobody asks for all of it at once
            if there + n > data.capacity() {
                let more = (2 * there).max(SOME).min(size).max(there + n);
                data.grow(more);
            }
            data.resize(there + n);
            data[there..].copy_from_slice(&some[..n]);
            if data.len() == size {
                is_enough = true;
                return Err(Fault::Damaged);
            }
            Ok(())
        });
        if is_enough { Ok(()) } else { done }
    }
}
/// So much is asked for at first, whatever the archive says.
const SOME: usize = 32 << 20;

/// For archives of the older kind.
impl ZpaqArchive {
    fn decode_segments(&self, all: &Streamed, list: &Listing, request: Request) -> Res {
        let Request { items, target, job, status, limit } = request;
        let outcome = Outcome::new(target, &list.items, status);
        let most = limit.unwrap_or(u64::MAX);
        // segments and the files that they belong to
        let (mut wants, mut files) = (Vec::<(usize, usize)>::new(), Vec::<Rest>::new());
        for i in items {
            let item = list.item(i);
            if item.folder || !self.has_content(list, i) {
                continue;
            }
            let file = &all.files[item.start as usize - 1];
            if file.attributes.is_none_or(|a| is_link(a) && !HAS_LINKS) {
                outcome.link(i, link_error())?;
                continue;
            }
            if file.is_doubtful {
                outcome.refuse(i, incomplete())?;
                continue;
            }
            let some = file.segments.clone().filter(|&s| all.segments[s].offset < most.max(1));
            let begin = wants.len();
            wants.add_each(some.map(|s| (s, files.len())));
            files.add(Rest::new(i, (wants.len() - begin) as u64));
        }
        wants.sort_unstable();
        let mut blocks: Vec<Range<usize>> = Vec::new();
        for (i, w) in wants.iter().enumerate() {
            match blocks.last_mut() {
                Some(range) if all.segments[wants[range.start].0].block == all.segments[w.0].block => range.end = i + 1,
                _ => blocks.add(i..i + 1),
            }
        }
        let budget = Budget::new(job.pool.size());
        job.pool.each(blocks.len(), Priority::Normal, |_| {
            job.check()?;
            let _span = trace::span("unzpaq");
            let turn = budget.begin();
            let wants = &wants[blocks[turn.number].clone()];
            let range = all.blocks[all.segments[wants[0].0].block as usize].clone();
            let mut r = Reader::new(self.whole.stretch(range.start, range.end, job.stop));
            let mut left = wants.iter().peekable();
            let done = (|| -> Res {
                if !r.block()? {
                    return Err(Fault::Damaged);
                }
                turn.take(r.plan().memory().saturating_add(1 << 20), job.stop)?;
                for number in 0.. {
                    let Some(&&(s, file)) = left.peek() else { break };
                    r.segment()?.ok_or(Fault::Damaged)?;
                    let segment = &all.segments[s];
                    let wanted = segment.number == number;
                    let rest = &files[file];
                    if wanted {
                        status.current(&list.item(rest.item).path);
                    }
                    let (mut sum, mut at, mut is_enough) = (Stream::new(), 0u64, false);
                    // Whoever has room for just so much gets no more.
                    let end = if target.keeps_a_list() { most } else { most.min(list.item(rest.item).size) };
                    let is_last = left.len() == 1 && limit.is_some();
                    let unpacked = r.unpack(&mut |data| {
                        sum.add(data);
                        let from = segment.offset + at;
                        at += data.len() as u64;
                        if wanted {
                            let part = &data[..end.saturating_sub(from).min(data.len() as u64) as usize];
                            if !part.is_empty() {
                                unsafe { target.write(rest.item, from, part) }?;
                                job.done(part.len() as u64);
                            }
                            if is_last && from + data.len() as u64 >= end {
                                is_enough = true;
                                return Err(Fault::Damaged);
                            }
                        }
                        Ok(())
                    });
                    let good = match unpacked {
                        Err(_) if is_enough => true,
                        done => {
                            done?;
                            // the size stands in the comment, and only matters if something else comes behind it
                            let file = &all.files[list.item(rest.item).start as usize - 1];
                            let is_alone = file.segments.len() == 1 && target.keeps_a_list();
                            let is_right = match r.sum()? {
                                Some(x) => x == sum.finish(),
                                // what comes later in a block can depend on all that is in front of it
                                None => !self.whole.is_refused(range.start..range.start + r.input.position()),
                            };
                            is_right && (is_alone || at == segment.size)
                        }
                    };
                    if wanted {
                        left.next();
                        if at == 0 {
                            // or a file with nothing in it would never come into being
                            unsafe { target.write(rest.item, segment.offset, &[]) }?;
                        }
                        if rest.has_come(1, good) {
                            outcome.close(rest.item, rest.is_good())?;
                        }
                    }
                }
                Ok(())
            })();
            let why = match done {
                Err(Fault::Error(e)) if e.code == Errc::Unsupported => Some(*e),
                Err(fault) if !fault.is_damage() => return Err(fault),
                _ => None,
            };
            // nothing behind something damaged can be unpacked
            for &(_, file) in left {
                let rest = &files[file];
                if rest.has_come(1, false) {
                    match &why {
                        Some(why) => outcome.refuse(rest.item, why.clone())?,
                        None => outcome.close(rest.item, false)?,
                    }
                }
            }
            Ok(())
        })?;
        self.verdict(outcome, limit)
    }
}

impl Kind for ZpaqArchive {
    fn sizes_are_certain(&self) -> bool {
        matches!(self.inside, Inside::Journal(_))
    }
    fn data_stays(&self) -> bool {
        false
    }
    fn more_files(&self) -> Vec<PathBuf> {
        self.parts.clone()
    }
    fn may_lack(&self) -> Option<Error> {
        match &self.damage {
            Some(e) if !e.detail.is_empty() => Some(Error { code: Errc::NotFound, ..e.clone() }),
            damage => may_lack(damage),
        }
    }
    fn disk_fails(&self) -> bool {
        self.known.any()
    }
    fn has_content(&self, list: &Listing, item: u32) -> bool {
        let item = list.item(item);
        item.size != 0
            || !item.folder
                && match &self.inside {
                    Inside::Journal(j) => {
                        let r = &j.records[item.start as usize - 1];
                        r.what == What::Link(false) || j.numbers(r).iter().any(|&n| j.find(n).is_none())
                    }
                    Inside::Stream(all) => {
                        let file = &all.files[item.start as usize - 1];
                        file.attributes.is_none() || file.is_doubtful || !file.segments.is_empty()
                    }
                }
    }
    fn decode(&self, list: &Listing, request: Request) -> Res {
        match &self.inside {
            Inside::Journal(journal) => self.decode_pieces(journal, list, request),
            Inside::Stream(all) => self.decode_segments(all, list, request),
        }
    }
    fn same(&self, files: Vec<Content>, stop: &StopToken) -> Res<Same> {
        match &self.inside {
            Inside::Journal(journal) => self.same_among(journal, &files, stop),
            Inside::Stream(_) => Ok(Same::default()),
        }
    }
    fn all_there_is(&self) -> Res<Option<Vec<Item>>> {
        if !self.all_versions {
            return Ok(None);
        }
        let mut all = Vec::new();
        let mut add = |i: usize, name: String, size: u64| {
            let path = plain_path(&tidy_name(&name, false));
            all.add(Item { path, size, start: i as u64 + 1, ..Default::default() });
        };
        match &self.inside {
            Inside::Journal(j) => {
                for (i, r) in j.records.iter().enumerate() {
                    if matches!(r.what, What::File | What::Link(_)) {
                        add(i, text_of(j.name(r)), j.size(r));
                    }
                }
            }
            Inside::Stream(s) => {
                for (i, file) in s.files.iter().enumerate() {
                    add(i, text_of(&file.name), file.size);
                }
            }
        }
        Ok(Some(all))
    }
}
