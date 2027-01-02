//! What the next image of a drive doesn't have to read, because it is certainly the same as in the version before.
//!
//! **A change that is missed here is a damaged backup that nobody notices.** So everything is read that isn't certain, and there is no exception for being quick.
//!
//! An image has a block for every megabyte of the disk with something in it. A block is taken over if all of this holds:
//! - Everything in it that is in use belongs to contents of ordinary files, and now it is the same parts of the same files as then, in the same places. Their entries in the table of all files are the same
//!   as well, but for what only says that somebody has read them.
//! - The volume and its change journal are the same, and there was no entry about these files since then. The journal says so if it goes back to that version. On a busy drive it may only have the last few hours, and then the
//!   entries of the files themselves do: NTFS writes the number of each entry of the journal into the file's own one as well. So if that is the same as then, number included, there was none, whether the journal still has the others
//!   or not. Only very old files have no room for that number, and those need the journal.
//! - When that version was made, nobody had one of these files open who had written to it. NTFS only makes one entry when a file is changed for the first time, and none for all that follows until the last
//!   one has closed it. That goes for memory that a file is mapped into as well: there, closing the file is not enough, and the entry with `CLOSE` comes when the mapping has gone, too. So an entry that is the same as then says
//!   nothing about a file that was open then: its contents may have changed all the same. Nobody has a file open any more if its last entry is from before Windows has started. The journal tells that if it goes back that far, or
//!   else a `Position` that somebody has written down before.
//!
//! Some things change without the journal, or nobody can say that they don't. `is_special` knows them, and they are always read. The reasons:
//! - **What belongs to NTFS**: the files with the first numbers, `$Extend`, folders, and everything else that is no contents of a file. NTFS writes that itself and makes no entries for it.
//! - **`System Volume Information`**: what Windows keeps for shadow copies, and writes past the file system.
//! - **Memory on the disk**: `pagefile.sys` and its like. The memory manager writes to the places of such a file without asking NTFS. In the registry it can have other names, so that goes for every file of the system that ends with
//!   `.sys`. The same is true of `hiberfil.sys` and `DumpStack.log.tmp`, which the drivers for crashes write.
//! - **What is written before NTFS runs**: the program that starts Windows changes `bootstat.dat` and its own settings in `BCD`. What else it may write to lies at the top of a drive and is a file of the system.
//! - **The registry**: the kernel has its files open from the start of Windows to its end. They do have entries in the journal, but nobody can say that each change makes one. Whatever has a `.LOG1`, `.LOG2` or `.LOG` of its
//!   own beside it is such a file, whoever it belongs to.
//! - **Logs of CLFS** (`.blf`, `.regtrans-ms`), which a driver writes: of some of them the journal knows nothing at all.
//!
//! - **Files of the system**: some drivers write to the places of their files without asking NTFS, such as that of Veeam, which notes in there what has changed on the drive (seen on a real PC). Nobody may move such a file
//!   meanwhile, and the attribute "system" keeps others from that. So whatever has it is read. Only its own counts, and Windows itself has no more than some hundred of them. That of a folder says nothing: Windows gives it to its fonts and to
//!   much below `ProgramData\Microsoft`, which are ordinary files.
//!
//! And some changes leave no trace whatever, such as those of a tool that writes to the drive itself. That's what `Since::Check` is for.
//!
//! Everything comes from the volume as it is read for the image, and nothing from the system, so tests can do all of it with files.
use core::ops::Range;
use std::sync::Mutex;

use super::MB;
use super::Reasons;
use super::ntfs::{
    ABOUT, Contents, DATA, NAME, NUMBER, Ntfs, TOP, VERSION, attributes, mend, name_of, number, sure, u16_at, u32_at,
};
use crate::Result;
use crate::base::bytes::{ByteReader, ByteWriter};
use crate::base::hash::hash_leaf;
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
/// A file that was written to so shortly before a copy was made is read for the next one as well. That is a precaution: nobody has seen contents reach the disk later than the entry that closes the file.
const SETTLED: u64 = 15 * 60 * 10_000_000;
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

/// Where the journal of a volume was when Windows was last shut down, or some time before that. Whatever lies in front of it is from before this start of Windows, whatever clocks say.
///
/// It has to come from the volume itself: in a shadow copy the journal can be a little longer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Position {
    /// Of the volume, all eight bytes, and of its journal.
    pub serial: u64,
    pub journal: u64,
    /// The number of its next entry.
    pub next: u64,
}
/// What is known of the time when somebody looks at a volume.
#[derive(Clone, Copy)]
pub struct When<'a> {
    pub closed: Closed,
    /// Of all volumes that somebody has written down.
    pub earlier: &'a [Position],
}
impl From<Closed> for When<'_> {
    fn from(closed: Closed) -> Self {
        Self { closed, earlier: &[] }
    }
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
    /// There is room for that number.
    has_number: bool,
    /// The same as the journal has it, plus one. 0: there is none.
    latest: u64,
    parent: u64,
    is_folder: bool,
    is_system: bool,
    /// It can change without an entry in the journal, for one of the reasons at the top.
    is_special: bool,
    /// Windows keeps the old contents for a shadow copy in there, and goes on writing while somebody reads that copy.
    is_moving: bool,
    /// Its last entry doesn't say that it was closed ...
    is_open: bool,
    /// ... and it is from before Windows has started, if times can be believed.
    is_old: bool,
    /// Of that entry, for those who want to know why something was missed.
    reasons: u32,
    time: u64,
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
    /// All of this stretch of the disk.
    pub fn has(&self, here: &Range<u64>) -> bool {
        self.at <= here.start && here.end <= self.end
    }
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
    /// Whatever has a lower number is from before Windows has started, see `Position`.
    earlier: Option<u64>,
    /// When the last entry was made, which is about when the copy was.
    newest: u64,
}

/// What the names of files say about who writes them, see the head of this file.
#[derive(Default)]
struct Names {
    /// Every name and its folder as one number, and the file that is called that.
    all: Vec<(u64, u64)>,
    /// What looks like a log of the registry: the same number for the file that it would belong to, and the log itself.
    logs: Vec<(u64, u64)>,
    /// Files that are written past the journal, whatever else is known of them.
    special: Vec<u64>,
}
impl Names {
    fn add(&mut self, name: &str, folder: u64, file: u64) {
        const ALWAYS: [&str; 7] = [
            "pagefile.sys",
            "swapfile.sys",
            "hiberfil.sys",
            "bootstat.dat",
            "bcd",
            "dumpstack.log",
            "dumpstack.log.tmp",
        ];
        // Letter by letter: as a whole, a Greek name can end in another letter than the same name with something behind it.
        let name: String = name.chars().flat_map(char::to_lowercase).collect();
        let number = |name: &str| hash_leaf(name.as_bytes(), folder);
        self.all.add((number(&name), file));
        for end in [".log1", ".log2", ".log"] {
            self.logs.add_each(name.strip_suffix(end).map(|hive| (number(hive), file)));
        }
        let is_always = [".log1", ".log2", ".blf", ".regtrans-ms"].iter().any(|end| name.ends_with(end));
        if is_always || ALWAYS.contains(&&name[..]) {
            self.special.add(file);
        }
    }
    fn sort_out(mut self, files: &mut [File]) {
        self.all.sort_unstable();
        for (hive, log) in self.logs {
            let first = self.all.partition_point(|x| x.0 < hive);
            for (_, file) in self.all[first..].iter().take_while(|x| x.0 == hive) {
                self.special.add_all(&[*file, log]);
            }
        }
        // a folder says nothing about what lies in it
        for n in self.special {
            let file = &mut files[n as usize];
            file.is_special |= !file.is_folder;
        }
        files.iter_mut().for_each(|f| f.is_special |= f.is_system && !f.is_folder);
    }
}

/// `at`: where the volume begins on the disk. None if nothing can be said about it. An error says the same.
pub fn look(volume: &Ntfs, at: u64, moment: When) -> Res<Option<Look>> {
    let closed = moment.closed;
    let _span = trace::span("(look at files)");
    let about = volume.read_entry(ABOUT)?.and_then(|entry| volume.contents(&entry, ABOUT, VERSION, "").ok().flatten());
    // whoever wants it checked by chkdsk may have come upon something
    let Some(Contents::Here(about)) = about else { return Ok(None) };
    if u16_at(&about, 10)? & 1 != 0 {
        return Ok(None);
    }
    let none = File {
        digest: UNKNOWN,
        last: 0,
        has_number: false,
        latest: 0,
        parent: 0,
        is_folder: false,
        is_system: false,
        is_special: false,
        is_moving: false,
        is_open: false,
        is_old: false,
        reasons: 0,
        time: 0,
    };
    let mut files = heap::filled(none, usize::try_from(volume.entries).map_err(|_| Fault::NoMemory)?);
    files.iter_mut().take(FIRST_FILE as usize).for_each(|f| f.is_special = true);
    let (mut pieces, mut links, mut journal) = (Vec::new(), Vec::new(), None);
    let mut names = Names::default();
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
        file.is_folder |= flags & 2 != 0;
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
                file.is_system = u32_at(value, 32)? & SYSTEM != 0;
                if value.len() >= 72 {
                    (file.last, file.has_number) = (number(value, 64, 8)?, true);
                }
            } else if a.kind == NAME && a.is_resident() {
                let value = value()?;
                let folder = number(value, 0, 8)? & NUMBER;
                // each of its names can be in another one
                if file.parent != 0 && file.parent != folder {
                    links.add((n_main, file.parent));
                }
                file.parent = folder;
                let name = name_of(value)?;
                names.add(&name, file.parent, n_main);
                match &name[..] {
                    "$UsnJrnl" if file.parent == EXTEND => journal = Some(n_main),
                    "System Volume Information" if file.parent == TOP => {
                        (file.is_special, file.is_moving) = (true, true)
                    }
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
    names.sort_out(&mut files);
    // Folders in special ones, however deep, and files with several names. Only now it is known which are folders: the entry with the name doesn't always say.
    links.add_each(
        files.iter().enumerate().filter(|(_, f)| f.is_folder && f.parent != 0).map(|(n, f)| (n as u64, f.parent)),
    );
    loop {
        let mut more = false;
        for &(n, parent) in &links {
            let Some(&above) = files.get(parent as usize).filter(|_| parent != TOP) else { continue };
            let file = &mut files[n as usize];
            if above.is_special && !file.is_special || above.is_moving && !file.is_moving {
                file.is_special |= above.is_special;
                file.is_moving |= above.is_moving;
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
    let mut newest = 0;
    let mut each = |x: Entry| {
        newest = x.time.unwrap_or(newest);
        is_old &= x.time.is_none_or(|t| t < started);
        is_long |= is_first && is_old && x.time.is_some();
        is_first = false;
        if let Some(file) = files.get_mut(x.file as usize) {
            file.latest = x.place + 1;
            file.is_open = x.reasons & CLOSE == 0;
            file.is_old = is_old;
            (file.reasons, file.time) = (x.reasons, newest);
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
    // a volume that somebody has put back as it was has less than that
    let is_it = |p: &&Position| (p.serial, p.journal) == (about.serial, about.journal) && p.next <= about.next;
    let earlier = moment.earlier.iter().find(is_it).map(|p| p.next);
    Ok(Some(Look { volume: about, cluster: volume.cluster, files, pieces, closed, is_long, earlier, newest }))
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
    /// That would be so if the journal went back to the start of Windows.
    is_unproven: bool,
    /// All of these files have room for the number of their last entry.
    has_numbers: bool,
    /// Which one.
    volume: usize,
}
impl Block {
    const NOTHING: Self =
        Self { layout: UNKNOWN, latest: 0, is_certain: false, is_unproven: false, has_numbers: false, volume: 0 };
}
impl Look {
    /// Everything that lies in this stretch of the disk, and what the journal last said about it. For the log of somebody who may read all of it.
    pub fn tell(&self, volume: &Ntfs, here: Range<u64>) -> String {
        let place = |cluster: u64| self.volume.at + cluster * self.cluster;
        let mut all: Vec<String> = Vec::new();
        let first = self.pieces.partition_point(|p| place(p.at + p.count) <= here.start);
        for p in self.pieces[first..].iter().take_while(|p| place(p.at) < here.end) {
            let f = &self.files[p.file as usize];
            let (from, to) =
                (place(p.at).max(here.start) - here.start, place(p.at + p.count).min(here.end) - here.start);
            let last = match f.latest {
                0 => format!("no entry in the journal, its own number is {}", f.last),
                n => format!(
                    "last entry {} at {}, reasons {:#x}, its own number is {}",
                    n - 1,
                    f.time,
                    f.reasons,
                    f.last
                ),
            };
            all.add(format!("{} (file {}, bytes {from} to {to}, {last})", volume.path_of(p.file), p.file));
        }
        all.join("; ")
    }
    /// Whether nobody has this file open who has written to it. So as long as it has no other entry, its contents stay as they are.
    fn is_certain(&self, file: &File) -> bool {
        if self.closed == Closed::All {
            return file.latest == 0 || file.latest == file.last.wrapping_add(1);
        }
        let is_before = |number: u64| self.earlier.is_some_and(|earlier| number < earlier);
        let started = if let Closed::Since(t) = self.closed { Some(t.saturating_sub(TWO_MINUTES)) } else { None };
        if let Some(latest) = file.latest.checked_sub(1) {
            let is_settled = || !file.is_open && file.time.saturating_add(SETTLED) <= self.newest;
            // without a clock that is right nobody knows how long ago that was
            let is_closed = is_before(latest) || started.is_some() && (file.is_old || is_settled());
            return is_closed && latest == file.last;
        }
        // whether the journal has everything since Windows has started
        let has_all = started.is_some() && self.is_long || self.earlier.is_some_and(|x| self.volume.begin <= x);
        if file.last == 0 {
            // never, as long as there is this journal
            let is_older = self.earlier.is_some() || started.is_some_and(|t| self.volume.journal < t);
            return is_older && (file.has_number || has_all);
        }
        file.last < self.volume.begin && (has_all || is_before(file.last))
    }
    /// It isn't certain, and only because nobody knows whether its last entry is from before the start of Windows.
    fn is_only_unproven(&self, file: &File) -> bool {
        file.latest == 0 && file.last < self.volume.begin
    }
    /// `used`: what is in use of this stretch of the disk. `number`: that of this volume. `read`: reads from the disk.
    fn block(
        &self, here: Range<u64>, used: &[(u64, u64)], number: usize, read: &dyn Fn(u64, &mut [u8]) -> Result,
    ) -> (Block, Vec<Part>) {
        let (mut all, mut doubtful, mut much) = (Vec::<u8>::new(), Vec::<(u64, u64)>::new(), 0);
        let mut block = Block { is_certain: true, has_numbers: true, volume: number, ..Block::NOTHING };
        let mut is_provable = true;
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
                if file.is_some_and(|x| self.is_moving(x.1)) {
                    return NOTHING;
                }
                match file.filter(|x| self.is_ordinary(x.1)) {
                    Some((n, file)) => {
                        note(at, end, n, &file.digest);
                        block.latest = block.latest.max(file.latest);
                        block.is_certain &= self.is_certain(file);
                        is_provable &= self.is_certain(file) || self.is_only_unproven(file);
                        block.has_numbers &= file.has_number;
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
            return NOTHING;
        }
        let mut some = heap::filled(0u8, much as usize);
        let mut parts: Vec<Part> = Vec::new();
        for (from, to) in doubtful {
            let some = &mut some[..(to - from) as usize];
            if read(from, some).is_err() {
                return NOTHING;
            }
            let digest = digest(some);
            note(from, to, u64::MAX, &digest);
            parts.add(Part { from: (from - here.start) as u32, to: (to - here.start) as u32, digest });
        }
        block.layout = digest(&all);
        block.is_unproven = is_provable && !block.is_certain;
        (block, parts)
    }
    fn is_moving(&self, file: &File) -> bool {
        file.is_moving || self.files.get(file.parent as usize).is_some_and(|f| f.is_moving)
    }
    /// What is in it only changes with an entry in the journal.
    fn is_ordinary(&self, file: &File) -> bool {
        let is_in_special = || file.parent != TOP && self.files.get(file.parent as usize).is_none_or(|f| f.is_special);
        !file.is_special && file.digest != UNKNOWN && !is_in_special()
    }
}

const NOTHING: (Block, Vec<Part>) = (Block::NOTHING, Vec::new());
/// Something in a block that only its contents can vouch for, and the digest that they had when somebody looked at it. The block itself is read later, and only if this is the same then, the next image may rely on it.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    from: u32,
    to: u32,
    digest: Digest,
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
    /// For each block.
    parts: Vec<Vec<Part>>,
}
impl Facts {
    /// `each_used` goes through what is in use between two places on the disk, and `read` reads there.
    pub fn of(
        looks: &[&Look], blocks: &[u32], each_used: impl Fn(u64, u64, &mut dyn FnMut(u64, u64)) + Sync,
        read: impl Fn(u64, &mut [u8]) -> Result + Sync,
    ) -> Self {
        /// Disks answer many small questions sooner if they come together.
        const THREADS: usize = 8;
        const STEP: usize = 64;
        let look = |b: u32| {
            let here = u64::from(b) * MB..(u64::from(b) + 1) * MB;
            let of = looks.iter().position(|x| x.volume.at <= here.start && here.end <= x.volume.end);
            let Some(i) = of else { return NOTHING };
            let mut used: Vec<(u64, u64)> = Vec::new();
            each_used(here.start, here.end, &mut |from, to| used.add((from, to)));
            looks[i].block(here, &used, i, &read)
        };
        let _span = trace::span("(look at blocks)");
        let mut all = heap::filled(NOTHING, blocks.len());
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
        let volumes = heap::gather(looks.iter().map(|x| x.volume));
        Self { volumes, all: heap::gather(all.iter().map(|x| x.0)), parts: heap::gather(all.into_iter().map(|x| x.1)) }
    }
    /// Which block of the image before each block is for certain.
    pub fn taken(&self, blocks: &[u32], old: &Kept) -> Vec<Option<usize>> {
        let is_taken = |(b, x): (&u32, &Block)| {
            let i = old.blocks.binary_search(b).ok()?;
            let then = old.layouts.get(i).filter(|l| **l != UNKNOWN && **l == x.layout);
            let now = self.volumes.get(x.volume)?;
            let before = old.volumes.iter().find(|v| v.at == now.at)?;
            let is_same = (before.end, before.serial, before.journal) == (now.end, now.serial, now.journal);
            // There is nothing about these files since then. If some of the journal since then has gone, their own entries say that, which are the same as then.
            let has_all = now.begin <= before.next || x.has_numbers;
            let is_known = before.next <= now.next && x.latest <= before.next && has_all;
            (then.is_some() && is_same && is_known).then_some(i)
        };
        if self.all.len() != blocks.len() {
            return heap::filled(None, blocks.len());
        }
        heap::gather(blocks.iter().zip(&self.all).map(is_taken))
    }
    /// How much of the image can't be taken over, and why. Only for the log: nothing depends on it. `taken`: what came of `taken()`.
    pub fn reasons(&self, blocks: &[u32], old: &Kept, taken: &[Option<usize>]) -> Reasons {
        let mut all = Reasons::default();
        for ((b, x), _) in blocks.iter().zip(&self.all).zip(taken).filter(|x| x.1.is_none()) {
            let why = match old.blocks.binary_search(b).map(|i| old.layouts.get(i)) {
                _ if x.layout == UNKNOWN => &mut all.always,
                Ok(Some(&UNKNOWN)) => &mut all.unsure,
                Ok(Some(_)) => &mut all.changed,
                _ => &mut all.new,
            };
            *why += MB;
        }
        all
    }
    /// How much the next image has to read only because the journal doesn't go back to the start of Windows. `kept`: what came of `keep`.
    pub fn unproven(&self, kept: &Kept) -> u64 {
        self.all.iter().zip(&kept.layouts).filter(|(x, layout)| x.is_unproven && **layout == UNKNOWN).count() as u64
            * MB
    }
    /// Whether somebody has to compare what is read of a block with what was there before.
    pub fn has_parts(&self, block: usize) -> bool {
        self.parts.get(block).is_some_and(|x| !x.is_empty())
    }
    /// `data`: all of the block, as it goes into the image.
    pub fn is_steady(&self, block: usize, data: &[u8]) -> bool {
        let is_same = |p: &Part| data.get(p.from as usize..p.to as usize).is_some_and(|x| digest(x) == p.digest);
        self.parts.get(block).is_none_or(|all| all.iter().all(is_same))
    }
    /// For the next time. `taken`: what came from the version before or was the same there, `is_steady`: whether nothing has changed in a block since somebody looked at it. What was certain then and has not been touched since then is still certain, even if the journal doesn't go back that far any more.
    pub fn keep(
        &self, name: &str, leaves: &[u64], blocks: &[u32], taken: &[Option<usize>], is_steady: impl Fn(usize) -> bool,
    ) -> Kept {
        let layouts = self.all.iter().enumerate().map(|(i, x)| {
            let is_certain = x.is_certain || taken.get(i).is_some_and(Option::is_some);
            if is_certain && is_steady(i) { x.layout } else { UNKNOWN }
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

/// Another number if what was written down before can't be relied on. With the first one, digests could be about something else than what went into the archive.
const SIGNATURE: &[u8; 8] = b"FurlSnc2";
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
