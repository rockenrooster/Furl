//! What the next image of a drive doesn't have to read, because it is certainly the same as in the version before.
//!
//! **A change that is missed here is a damaged backup that nobody notices.** So everything is read that isn't certain, and there is no exception for being quick.
//!
//! An image has a block for every megabyte of the disk with something in it. A block is taken over if all of this holds:
//! - Everything in it that is in use belongs to contents of ordinary files, and now it is the same parts of the same files as then, in the same places. Their entries in the table of all files are the same
//!   as well, but for what only says that somebody has read them.
//! - The volume and its change journal are the same, the journal goes back to that version without a gap, and it has nothing about these files since then.
//! - When that version was made, nobody had one of these files open who had written to it. NTFS only makes one entry when a file is changed for the first time, and none for all that follows until the last
//!   one has closed it. That goes for memory that a file is mapped into as well: there, closing the file is not enough, and the entry with `CLOSE` comes when the mapping has gone, too.
//!
//! Some things change without the journal: folders and all other metadata, what Windows keeps for shadow copies, and what is written while it starts. `is_special` knows them. And some leave no trace at all, such as a
//! tool that writes to the drive itself. That's what `Since::Check` is for.
//!
//! Everything comes from the volume as it is read for the image, and nothing from the system, so tests can do all of it with files.
use core::ops::Range;
use std::sync::Mutex;

use super::MB;
use super::ntfs::{
    ABOUT, Contents, DATA, NAME, NUMBER, Ntfs, TOP, VERSION, attributes, mend, name_of, number, sure, u16_at, u32_at,
};
use crate::Result;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::heap::{self, Roomy};
use crate::base::pool::lock;
use crate::base::sha256::sha256;
use crate::base::{Fault, Res, trace};

const ABOUT_FILE: u32 = 0x10;
/// The folder with the journal and other things of NTFS.
const EXTEND: u64 = 11;
/// Files with lower numbers belong to NTFS.
const FIRST_FILE: u64 = 24;
/// Microsoft's name for the last entry of a file that nobody has open any more.
const CLOSE: u32 = 1 << 31;
/// Clocks are set right now and then.
const TWO_MINUTES: u64 = 120 * 10_000_000;
/// If no more than this of a megabyte is anything but contents of ordinary files, such as folders, that is read, and its digest stands for it. Otherwise all of it is read.
const MOST_DOUBT: u64 = MB / 4;
/// No entry of the journal goes beyond one of these.
const PAGE: usize = 4096;

/// Since when nobody can have a file open any more that was changed before.
// only a drive in use says more than that, and nobody but Windows has one here
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Closed {
    /// Nobody uses this volume.
    All,
    /// That's when Windows started, by its own clock.
    Since(u64),
    /// Only the journal can tell.
    Unknown,
}

/// A short digest. All zeros if nothing is known.
type Digest = [u8; 16];
const UNKNOWN: Digest = [0; 16];
fn digest(data: &[u8]) -> Digest {
    *sha256(data).first_chunk().unwrap()
}

#[derive(Clone, Copy)]
struct File {
    /// Of all its entries in the table.
    digest: Digest,
    /// The number of its last entry in the journal, as the table has it. 0 if there never was one: then there may be no room for the number either, as in files that came with an image of Windows. That makes
    /// no difference, because the first entry of the journal tells as well.
    last: u64,
    /// The same as the journal has it, plus one. 0: there is none.
    latest: u64,
    parent: u64,
    is_special: bool,
    /// Its last entry doesn't say that it was closed ...
    is_open: bool,
    /// ... and it is from before Windows has started, if times can be believed.
    is_old: bool,
}
/// Contents of a file: clusters, and whose they are.
#[derive(Clone, Copy)]
struct Piece {
    at: u64,
    count: u64,
    file: u64,
}
/// A volume and its journal.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Volume {
    /// On the disk.
    at: u64,
    end: u64,
    serial: u64,
    journal: u64,
    /// What the journal has: from here on ...
    begin: u64,
    /// ... and here the next entry goes.
    next: u64,
}
impl Volume {
    /// For a volume that gets a disk around it.
    pub fn move_by(&mut self, n: u64) {
        (self.at, self.end) = (self.at + n, self.end + n);
    }
}
/// All that there is to know about the files on a volume.
pub struct Look {
    pub volume: Volume,
    cluster: u64,
    files: Vec<File>,
    pieces: Vec<Piece>,
    closed: Closed,
    /// The journal goes back to before Windows has started, so what is no longer in there is older than that.
    is_long: bool,
}

/// `at`: where the volume begins on the disk. None if nothing can be said about it. An error says the same.
pub fn look(volume: &Ntfs, at: u64, closed: Closed) -> Res<Option<Look>> {
    let _span = trace::span("(look at files)");
    let about = volume.read_entry(ABOUT)?.and_then(|entry| volume.contents(&entry, ABOUT, VERSION, "").ok().flatten());
    // whoever wants it checked by chkdsk may have come upon something
    let Some(Contents::Here(about)) = about else { return Ok(None) };
    if u16_at(&about, 10)? & 1 != 0 {
        return Ok(None);
    }
    let none =
        File { digest: UNKNOWN, last: 0, latest: 0, parent: 0, is_special: false, is_open: false, is_old: false };
    let mut files = heap::filled(none, usize::try_from(volume.entries).map_err(|_| Fault::NoMemory)?);
    files.iter_mut().take(FIRST_FILE as usize).for_each(|f| f.is_special = true);
    let (mut pieces, mut folders, mut journal) = (Vec::new(), Vec::new(), None);
    volume.each_entry(&mut |n, entry| {
        if &entry[..4] != b"FILE" {
            return sure(&entry[..4] != b"BAAD");
        }
        if entry[22] & 1 == 0 {
            return Ok(());
        }
        mend(entry)?;
        let main = number(entry, 32, 8)?;
        let n_main = if main == 0 { n } else { main & NUMBER };
        sure(n_main < volume.entries)?;
        let file = &mut files[n_main as usize];
        let flags = u16_at(entry, 22)?;
        // in use, and a folder; whatever else there is belongs to NTFS
        file.is_special |= flags & !3 != 0;
        // What changes when somebody only reads the file, or when other files change: the place in the log, the marks at the ends of sectors, and when it was last read.
        let (marks, count) = (u16_at(entry, 4)?, u16_at(entry, 6)?);
        let mut without = [8..16, marks..marks + 2 * count, 0..0];
        for a in attributes(entry)? {
            let value = || -> Res<&[u8]> {
                let (size, at) = (u32_at(a.data, 16)?, u16_at(a.data, 20)?);
                a.data.get(at..at + size).ok_or(Fault::Damaged)
            };
            if a.kind == ABOUT_FILE {
                sure(a.is_resident())?;
                let value = value()?;
                let begin = value.as_ptr() as usize - entry.as_ptr() as usize;
                without[2] = begin + 24..begin + 32;
                const SYSTEM: usize = 4;
                file.is_special |= u32_at(value, 32)? & SYSTEM != 0;
                if value.len() >= 72 {
                    file.last = number(value, 64, 8)?;
                }
            } else if a.kind == NAME && a.is_resident() {
                let value = value()?;
                file.parent = number(value, 0, 8)? & NUMBER;
                if flags & 2 != 0 {
                    folders.add((n_main, file.parent));
                }
                match &name_of(value)?[..] {
                    "$UsnJrnl" if file.parent == EXTEND => journal = Some(n_main),
                    "System Volume Information" if file.parent == TOP => file.is_special = true,
                    _ => {}
                }
            } else if a.kind == DATA && !a.is_resident() {
                for run in a.places(volume.clusters)?.0 {
                    if let Some(at) = run.at {
                        pieces.add(Piece { at, count: run.count, file: n_main });
                    }
                }
            }
        }
        without.into_iter().for_each(|x| entry[x].fill(0));
        let mut all = heap::copy_of(&n.to_le_bytes());
        all.add_all(entry);
        // in whatever order they come
        file.digest.iter_mut().zip(digest(&all)).for_each(|(a, b)| *a ^= b);
        Ok(())
    })?;
    // folders in special ones, however deep
    loop {
        let mut more = false;
        for &(n, parent) in &folders {
            if files.get(parent as usize).is_some_and(|f| f.is_special && parent != TOP)
                && !files[n as usize].is_special
            {
                files[n as usize].is_special = true;
                more = true;
            }
        }
        if !more {
            break;
        }
    }
    pieces.sort_unstable_by_key(|p| p.at);
    sure(pieces.windows(2).all(|x| x[0].at + x[0].count <= x[1].at))?;

    let Some(journal) = journal else { return Ok(None) };
    let entry = volume.read_entry(journal)?.ok_or(Fault::Damaged)?;
    let (Some(Contents::Here(about)), Some(Contents::There(runs, next))) =
        (volume.contents(&entry, journal, DATA, "$Max")?, volume.contents(&entry, journal, DATA, "$J")?)
    else {
        return Ok(None);
    };
    // a journal is called by when it was made
    let (name, lowest) = (number(&about, 16, 8)?, number(&about, 24, 8)?);
    let Some(first) = runs.0.iter().position(|r| r.at.is_some()) else { return Ok(None) };
    sure(runs.0[first..].iter().all(|r| r.at.is_some()) && next <= runs.end().saturating_mul(volume.cluster))?;
    let begin = lowest.max(runs.0[first].first * volume.cluster);
    let started = match closed {
        Closed::Since(t) => t.saturating_sub(TWO_MINUTES),
        _ => 0,
    };
    // Since Windows has started nobody has set the clock (`Closed`), but before that somebody may have. So with the first entry that can be from after the start, all that follow are as well.
    let (mut is_first, mut is_long, mut is_old) = (true, false, true);
    let mut each = |x: Entry| {
        is_old &= x.time.is_none_or(|t| t < started);
        is_long |= is_first && is_old && x.time.is_some();
        is_first = false;
        if let Some(file) = files.get_mut(x.file as usize) {
            file.latest = x.place + 1;
            file.is_open = x.reasons & CLOSE == 0;
            file.is_old = is_old;
        }
    };
    const AT_ONCE: u64 = MB;
    let mut some = heap::filled(0u8, AT_ONCE as usize);
    let mut from = begin / PAGE as u64 * PAGE as u64;
    while from < next {
        let n = (next - from).min(AT_ONCE) as usize;
        volume.read_in(&runs, from, &mut some[..n])?;
        for (i, page) in some[..n].chunks(PAGE).enumerate() {
            entries_in(page, from + (i * PAGE) as u64, begin, &mut each)?;
        }
        from += n as u64;
    }
    let mut boot = [0; 512];
    volume.disk.read(0, &mut boot)?;
    let about = Volume {
        at,
        end: at + volume.clusters * volume.cluster,
        serial: number(&boot, 72, 8)?,
        journal: name,
        begin,
        next,
    };
    Ok(Some(Look { volume: about, cluster: volume.cluster, files, pieces, closed, is_long }))
}

/// An entry of the journal.
struct Entry {
    place: u64,
    file: u64,
    /// The newest kind, which only tells of parts of files, has none.
    time: Option<u64>,
    reasons: u32,
}
/// Those on one page, as far as they don't lie in front of `begin`.
fn entries_in(page: &[u8], place: u64, begin: u64, f: &mut impl FnMut(Entry)) -> Res {
    let mut at = 0;
    while at + 8 <= page.len() {
        let size = u32_at(page, at)?;
        if size == 0 {
            break; // the next one had no room here
        }
        sure(size >= 56 && size % 8 == 0 && at + size <= page.len())?;
        let x = &page[at..at + size];
        // where the place, the time and the reasons stand
        let (own, time, reasons) = match u16_at(x, 4)? {
            2 => (24, Some(32), 40),
            3 => (40, Some(48), 56),
            4 => (40, None, 48),
            _ => return sure(false),
        };
        let here = place + at as u64;
        if here >= begin {
            sure(number(x, own, 8)? == here)?;
            let time = time.map(|at| number(x, at, 8)).transpose()?;
            f(Entry { place: here, file: number(x, 8, 8)? & NUMBER, time, reasons: u32_at(x, reasons)? as u32 });
        }
        at += size;
    }
    Ok(())
}

/// What is in one block of an image.
#[derive(Clone, Copy, Debug)]
pub struct Block {
    /// Which parts of which files. `UNKNOWN` if anything else is in there.
    layout: Digest,
    /// Of these files the last entry in the journal, plus one.
    latest: u64,
    /// Nobody can change one of these files without another entry.
    is_certain: bool,
    /// Which one.
    volume: usize,
}
impl Block {
    const NOTHING: Self = Self { layout: UNKNOWN, latest: 0, is_certain: false, volume: 0 };
}
impl Look {
    fn is_certain(&self, file: &File) -> bool {
        if file.latest != 0 {
            let is_closed = match self.closed {
                Closed::All => true,
                Closed::Since(_) => !file.is_open || file.is_old,
                Closed::Unknown => !file.is_open,
            };
            return is_closed && file.latest == file.last.wrapping_add(1);
        }
        match self.closed {
            Closed::All => true,
            // never, as long as there is this journal
            Closed::Since(t) if file.last == 0 => self.volume.journal < t.saturating_sub(TWO_MINUTES),
            Closed::Since(_) => file.last < self.volume.begin && self.is_long,
            Closed::Unknown => false,
        }
    }
    /// `used`: what is in use of this stretch of the disk. `number`: that of this volume. `read`: reads from the disk.
    fn block(
        &self, here: Range<u64>, used: &[(u64, u64)], number: usize, read: &dyn Fn(u64, &mut [u8]) -> Result,
    ) -> Block {
        let (mut all, mut doubtful, mut much) = (Vec::<u8>::new(), Vec::<(u64, u64)>::new(), 0);
        let mut block = Block { latest: 0, is_certain: true, volume: number, layout: UNKNOWN };
        let mut note = |from: u64, to: u64, whose: u64, digest: &Digest| {
            for n in [from - here.start, to - here.start, whose] {
                all.add_all(&n.to_le_bytes());
            }
            all.add_all(digest);
        };
        for &(from, to) in used {
            let mut at = from;
            let cluster = (from - self.volume.at) / self.cluster;
            let mut i = self.pieces.partition_point(|p| p.at + p.count <= cluster);
            while at < to {
                // to the end of this piece, or to the beginning of the next one
                let place = |cluster: u64| (self.volume.at + cluster * self.cluster).min(to);
                let next = self.pieces.get(i).map_or((to, to), |p| (place(p.at), place(p.at + p.count)));
                let file = self.pieces.get(i).filter(|_| next.0 <= at).map(|p| (p.file, &self.files[p.file as usize]));
                let end = if file.is_some() { next.1 } else { next.0 };
                i += usize::from(file.is_some());
                match file.filter(|x| self.is_ordinary(x.1)) {
                    Some((n, file)) => {
                        note(at, end, n, &file.digest);
                        block.latest = block.latest.max(file.latest);
                        block.is_certain &= self.is_certain(file);
                    }
                    None => {
                        doubtful.add((at, end));
                        much += end - at;
                    }
                }
                at = end;
            }
        }
        if much > MOST_DOUBT {
            return Block::NOTHING;
        }
        let mut some = heap::filled(0u8, much as usize);
        for (from, to) in doubtful {
            let some = &mut some[..(to - from) as usize];
            if read(from, some).is_err() {
                return Block::NOTHING;
            }
            note(from, to, u64::MAX, &digest(some));
        }
        block.layout = digest(&all);
        block
    }
    /// What is in it only changes with an entry in the journal.
    fn is_ordinary(&self, file: &File) -> bool {
        let is_in_special = || file.parent != TOP && self.files.get(file.parent as usize).is_none_or(|f| f.is_special);
        !file.is_special && file.digest != UNKNOWN && !is_in_special()
    }
}

/// An image, for the next one.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Kept {
    pub name: String,
    /// The checksums of all megabytes of the file, with those in front of the blocks.
    pub leaves: Vec<u64>,
    /// Which megabytes of the disk the blocks are.
    pub blocks: Vec<u32>,
    pub layouts: Vec<Digest>,
    pub volumes: Vec<Volume>,
}
/// What is known of all blocks of an image that is being made.
#[derive(Default)]
pub struct Facts {
    volumes: Vec<Volume>,
    all: Vec<Block>,
}
impl Facts {
    /// `each_used` goes through what is in use between two places on the disk, and `read` reads there.
    pub fn of(
        looks: &[Look], blocks: &[u32], each_used: impl Fn(u64, u64, &mut dyn FnMut(u64, u64)) + Sync,
        read: impl Fn(u64, &mut [u8]) -> Result + Sync,
    ) -> Self {
        /// Disks answer many small questions sooner if they come together.
        const THREADS: usize = 8;
        const STEP: usize = 64;
        let look = |b: u32| {
            let here = u64::from(b) * MB..(u64::from(b) + 1) * MB;
            let of = looks.iter().position(|x| x.volume.at <= here.start && here.end <= x.volume.end);
            let Some(i) = of else { return Block::NOTHING };
            let mut used: Vec<(u64, u64)> = Vec::new();
            each_used(here.start, here.end, &mut |from, to| used.add((from, to)));
            looks[i].block(here, &used, i, &read)
        };
        let _span = trace::span("(look at blocks)");
        let mut all = heap::filled(Block::NOTHING, blocks.len());
        let tasks = Mutex::new(blocks.chunks(STEP).zip(all.chunks_mut(STEP)));
        std::thread::scope(|scope| {
            let work = || {
                loop {
                    let Some((blocks, to)) = lock(&tasks).next() else { break };
                    blocks.iter().zip(to).for_each(|(b, to)| *to = look(*b));
                }
            };
            // what has no thread of its own is done here
            for _ in 1..THREADS {
                let _ = std::thread::Builder::new().spawn_scoped(scope, work);
            }
            work();
        });
        Self { volumes: heap::gather(looks.iter().map(|x| x.volume)), all }
    }
    /// Which block of the image before each block is for certain.
    pub fn taken(&self, blocks: &[u32], old: &Kept) -> Vec<Option<usize>> {
        let is_taken = |(b, x): (&u32, &Block)| {
            let i = old.blocks.binary_search(b).ok()?;
            let then = old.layouts.get(i).filter(|l| **l != UNKNOWN && **l == x.layout);
            let now = self.volumes.get(x.volume)?;
            let before = old.volumes.iter().find(|v| v.at == now.at)?;
            let is_same = (before.end, before.serial, before.journal) == (now.end, now.serial, now.journal);
            // the journal goes back to then without a gap, and there is nothing about these files since then
            let is_known = (now.begin..=now.next).contains(&before.next) && x.latest <= before.next;
            (then.is_some() && is_same && is_known).then_some(i)
        };
        if self.all.len() != blocks.len() {
            return heap::filled(None, blocks.len());
        }
        heap::gather(blocks.iter().zip(&self.all).map(is_taken))
    }
    /// For the next time. What was certain then and has not been touched since then is still certain, even if the journal doesn't go back that far any more.
    pub fn keep(&self, name: &str, leaves: &[u64], blocks: &[u32], taken: &[Option<usize>]) -> Kept {
        let layouts = self.all.iter().enumerate().map(|(i, x)| {
            let is_certain = x.is_certain || taken.get(i).is_some_and(Option::is_some);
            if is_certain { x.layout } else { UNKNOWN }
        });
        Kept {
            name: name.into(),
            leaves: heap::copy_of(leaves),
            blocks: heap::copy_of(blocks),
            layouts: heap::gather(layouts),
            volumes: heap::copy_of(&self.volumes),
        }
    }
}

const SIGNATURE: &[u8; 8] = b"FurlSnc1";
/// All images of a version.
pub fn write(all: &[Kept]) -> Vec<u8> {
    let mut w = ByteWriter::new();
    w.bytes(SIGNATURE);
    w.number(all.len() as u64);
    for x in all {
        w.sized(x.name.as_bytes());
        w.number(x.leaves.len() as u64);
        x.leaves.iter().for_each(|n| w.fixed64(*n));
        w.number(x.blocks.len() as u64);
        x.blocks.iter().for_each(|n| w.bytes(&n.to_le_bytes()));
        x.layouts.iter().for_each(|n| w.bytes(n));
        w.number(x.volumes.len() as u64);
        for v in &x.volumes {
            [v.at, v.end, v.serial, v.journal, v.begin, v.next].into_iter().for_each(|n| w.fixed64(n));
        }
    }
    let check = sha256(w.data());
    w.bytes(&check);
    w.into_data()
}
/// Nothing if anything in there is not as it was.
pub fn read(data: &[u8]) -> Vec<Kept> {
    let look = || {
        let (data, check) = data.split_last_chunk::<32>()?;
        (sha256(data) == *check && data.starts_with(SIGNATURE)).then_some(())?;
        let mut r = ByteReader::new(&data[SIGNATURE.len()..]);
        let most = data.len() as u64;
        let mut all = Vec::new();
        for _ in 0..r.number_up_to(most) {
            let name = String::from_utf8(heap::copy_of(r.sized())).ok()?;
            let n = r.number_up_to(most / 8);
            let leaves = heap::gather((0..n).map(|_| r.fixed64()));
            let n = r.number_up_to(most / 20);
            let blocks =
                heap::gather(r.bytes(4 * n).chunks_exact(4).map(|x| u32::from_le_bytes(x.try_into().unwrap())));
            let layouts = heap::gather(r.bytes(16 * n).chunks_exact(16).map(|x| Digest::try_from(x).unwrap()));
            let n = r.number_up_to(most / 48);
            let volumes = heap::gather((0..n).map(|_| {
                let [at, end, serial, journal, begin, next] = core::array::from_fn(|_| r.fixed64());
                Volume { at, end, serial, journal, begin, next }
            }));
            let is_right = leaves.len() >= blocks.len() && layouts.len() == blocks.len();
            (r.ok() && is_right && blocks.is_sorted_by(|a, b| a < b)).then_some(())?;
            all.add(Kept { name, leaves, blocks, layouts, volumes });
        }
        (r.ok() && r.at_end()).then_some(all)
    };
    look().unwrap_or_default()
}

#[cfg(test)]
mod tests;
