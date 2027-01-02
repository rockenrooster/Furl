//! Images of drives: a whole volume, or a whole disk with all that a PC needs to start from it, as one file in an archive. That file is a virtual disk
//! (VHDX), which Windows opens like a drive, and from which a virtual PC can start.
//!
//! It never lies on a disk before it is extracted. `Image` makes it up while the archive reads it: the tables that a virtual disk begins
//! with, and behind them those blocks in which there is something. What the file system calls free reads as zeros, and so do files that
//! were memory of Windows until it was shut down. Archives know nothing of all this: for them it is a large file that changes a little
//! from one version to the next.
mod journal;
mod moment;
mod ntfs;
mod plain;
mod plan;
mod restore;
#[cfg(windows)]
mod shadow;
mod since;
mod smaller;
mod table;
pub mod vhdx;
#[cfg(windows)]
mod volume;

use core::sync::atomic::{AtomicBool, Ordering};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
#[cfg(windows)]
use std::time::{Duration, Instant};

use crate::archive::crypto::random;
use crate::archive::inside::Inside;
use crate::archive::io::{File, Found, MadeUp, facts_of, is_about_refused, now};
#[cfg(windows)]
use crate::archive::io::{Place, paths_of, places_of, volumes};
use crate::archive::versions;
use crate::base::hash::hash_combine;
use crate::base::heap::{self, Roomy};
use crate::base::pool::{attempt, lock};
use crate::base::{Fault, Res};
use crate::*;
pub use moment::{Moment, pretend_copies};
use ntfs::{Ntfs, Used};
use plain::Plain;
pub use restore::{drives, restore};
#[cfg(windows)]
use shadow::Shadow;
pub use since::Position;
use since::{Closed, Facts, Kept, Look, When};
use table::Layout;
pub use vhdx::place_of_size;
use vhdx::{BLOCK, Vhdx};
#[cfg(windows)]
use volume::{Aligned, Device};

const MB: u64 = 1 << 20;

/// Bytes at positions: a disk, a volume, or a file that is one of them.
pub trait Disk: Send + Sync {
    fn size(&self) -> u64;
    /// How large a sector is; 0 if there is nobody to tell.
    fn sector(&self) -> u32;
    /// Fills all of `to`. If something of that lies behind the end, it does not work.
    fn read(&self, at: u64, to: &mut [u8]) -> Result;
    /// The volume that begins there is a copy that Windows has made, and before that it has written down everything.
    fn is_copy(&self, _at: u64) -> bool {
        false
    }
    /// There are only zeros, and nobody has to read them to know that.
    fn is_empty(&self, _at: u64, _size: u64) -> bool {
        false
    }
    /// What messages call it.
    fn path(&self) -> &Path;
}

fn unusable(why: &str, path: &Path) -> Fault {
    Error::new(Errc::Unsupported, why, path).into()
}
fn behind_the_end(path: &Path) -> Error {
    Error::new(Errc::Corrupt, "It ends too early.", path)
}

/// Puts bytes over what has been read from `at` on, wherever they stand: from which byte on, and what.
fn lay_over(fixed: &[(u64, Vec<u8>)], at: u64, to: &mut [u8]) {
    let end = at + to.len() as u64;
    for (from, data) in fixed {
        let (first, last) = (at.max(*from), end.min(from + data.len() as u64));
        if first < last {
            let there = &data[(first - from) as usize..(last - from) as usize];
            to[(first - at) as usize..(last - at) as usize].copy_from_slice(there);
        }
    }
}

/// A part of a disk, like a disk of its own.
struct Section {
    disk: Arc<dyn Disk>,
    at: u64,
    size: u64,
}
impl Disk for Section {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if at.checked_add(to.len() as u64).is_none_or(|end| end > self.size) {
            return Err(behind_the_end(self.path()));
        }
        self.disk.read(self.at + at, to)
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        self.disk.is_empty(self.at + at, size)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}

/// A disk that is in use. What Windows has made copies of is read from these, so that all volumes on it are as they were at the same moment, and everything
/// else as it is.
#[cfg(any(windows, test))]
struct InUse {
    disk: Arc<dyn Disk>,
    /// Where a volume begins, and the copy of it, one behind the other.
    copies: Vec<(u64, Arc<dyn Disk>)>,
}
#[cfg(any(windows, test))]
impl Disk for InUse {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, mut at: u64, mut to: &mut [u8]) -> Result {
        if at.checked_add(to.len() as u64).is_none_or(|end| end > self.size()) {
            return Err(behind_the_end(self.path()));
        }
        while !to.is_empty() {
            // up to the next border
            let i = self.copies.partition_point(|(begin, copy)| begin + copy.size() <= at);
            let (from, inside, border) = match self.copies.get(i) {
                Some((begin, copy)) if *begin <= at => (copy, at - begin, begin + copy.size()),
                next => (&self.disk, at, next.map_or(u64::MAX, |x| x.0)),
            };
            let part;
            (part, to) = to.split_at_mut((border - at).min(to.len() as u64) as usize);
            from.read(inside, part)?;
            at += part.len() as u64;
        }
        Ok(())
    }
    fn is_copy(&self, at: u64) -> bool {
        self.copies.iter().any(|(begin, _)| *begin == at)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}

/// A disk that is made up around a volume, because a virtual disk is not one without a table of partitions.
struct Framed {
    volume: Arc<dyn Disk>,
    frame: table::Frame,
}
impl Disk for Framed {
    fn size(&self) -> u64 {
        self.frame.size
    }
    fn sector(&self) -> u32 {
        self.volume.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        let end = at + to.len() as u64;
        if end > self.size() {
            return Err(behind_the_end(self.path()));
        }
        to.fill(0);
        // what `from`, which begins at `begin`, has of it
        let mut take = |begin: u64, size: u64, copy: &mut dyn FnMut(u64, &mut [u8]) -> Result| {
            let (first, last) = (at.max(begin), end.min(begin + size));
            if first < last {
                copy(first - begin, &mut to[(first - at) as usize..(last - at) as usize])
            } else {
                Ok(())
            }
        };
        for (begin, data) in [(0, &self.frame.front), (self.size() - self.frame.back.len() as u64, &self.frame.back)] {
            take(begin, data.len() as u64, &mut |at, to| {
                to.copy_from_slice(&data[at as usize..][..to.len()]);
                Ok(())
            })?;
        }
        take(MB, self.volume.size(), &mut |at, to| self.volume.read(at, to))
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let (begin, end) = (MB, MB + self.volume.size());
        at >= begin && at + size <= end && self.volume.is_empty(at - begin, size)
    }
    fn path(&self) -> &Path {
        self.volume.path()
    }
}

/// A volume of which it is known what is free.
struct Space {
    at: u64,
    cluster: u64,
    used: Used,
}
impl Space {
    fn end(&self) -> u64 {
        self.at + self.used.clusters * self.cluster
    }
}

/// Random numbers, as they name disks, partitions and files.
fn new_ids<const N: usize>() -> Res<[[u8; 16]; N]> {
    let mut ids = [[0; 16]; N];
    for id in &mut ids {
        random(id)?;
        // says that it is a random one
        (id[7], id[8]) = (id[7] & 0x0F | 0x40, id[8] & 0x3F | 0x80);
    }
    Ok(ids)
}

/// The file with a virtual disk, as if it was there.
struct Image {
    disk: Arc<dyn Disk>,
    /// In the order in which they lie on it.
    spaces: Vec<Space>,
    /// What stands in front of the blocks.
    head: Vec<u8>,
    /// Those of the disk that have something in them.
    blocks: Vec<u32>,
    /// Nobody can change it any more.
    still: bool,
    /// For the next image, if somebody wants to know that.
    facts: Facts,
    /// Only for a check: what there is to know about the files, one volume after the other.
    looks: Vec<(Ntfs, Look)>,
    before: Before,
    /// The checksums of all megabytes, as soon as they are known.
    leaves: Mutex<Vec<u64>>,
    /// Blocks that somebody has read.
    was_read: Vec<AtomicBool>,
    /// Of these, all that changed while the image was made, or that nobody has read in one piece. Only for those with something in them that is compared by its contents.
    is_moving: Vec<AtomicBool>,
    /// It goes when nobody reads from it any more.
    #[cfg(windows)]
    _shadow: Option<Shadow>,
    /// How long it took Windows to make that.
    #[cfg(windows)]
    copying: Duration,
}
/// What is known of the image before.
#[derive(Default)]
struct Before {
    old: Kept,
    /// For each block the one there that is the same for certain.
    taken: Vec<Option<usize>>,
    reasons: Reasons,
    /// Everything is read all the same, to compare it.
    reads_all: bool,
    /// The version before has this very image.
    belongs: AtomicBool,
}
impl Before {
    /// The number of the megabyte in the file, and its checksum.
    fn leaf(&self, block: usize) -> Option<(u64, u64)> {
        let old = (*self.taken.get(block)?)?;
        let leaf = self.old.leaves.len() - self.old.blocks.len() + old;
        self.belongs.load(Ordering::Relaxed).then(|| (leaf as u64, self.old.leaves[leaf]))
    }
}
impl Image {
    /// `source`: a drive ("C:"), a disk ("\\.\PhysicalDrive3"), or a file with the contents of a disk or a volume. `looks`: for an archive that will have another image of it. See `When::earlier`.
    fn open(source: &Path, looks: Option<&[Position]>) -> Res<(Self, ImageInfo)> {
        #[cfg(windows)]
        if let Some(volume) = volume_of(source) {
            let begin = Instant::now();
            let shadow = Shadow::of(&[volume], source)?;
            let copying = begin.elapsed();
            let device = shadow.devices()[0].as_deref().ok_or(Errc::Unsupported)?;
            let (mut image, about) = Self::of_device(device, source, looks)?;
            (image._shadow, image.copying) = (Some(shadow), copying);
            return Ok((image, about));
        }
        #[cfg(windows)]
        if let Some(number) = disk_number(source) {
            return Self::of_disk_in_use(number, source, looks);
        }
        if cfg!(not(windows)) && (volume_of(source).is_some() || source.starts_with("/dev")) {
            let why = "Images of drives that are in use are only made on Windows. Here they are made of files with the contents of a disk.";
            return Err(unusable(why, source));
        }
        if source.is_dir() {
            let why = "An image is made of a drive, or of a file with the contents of a disk. For folders there are snapshots.";
            return Err(Error::new(Errc::InvalidArgument, why, source).into());
        }
        // Nobody writes to it while it is being read, where the system can promise that. Elsewhere it is read once.
        let (file, still) = match File::open_still(source) {
            Ok(file) => (file, true),
            Err(e) if cfg!(windows) => return Err(e.into()),
            Err(_) => (File::open(source)?, false),
        };
        let disk: Arc<dyn Disk> =
            if Vhdx::is_one(&file) { Arc::new(Vhdx::open(file)?) } else { Arc::new(Plain::new(file)?) };
        let (image, about) = Self::of_all(disk, false, true, looks.map(|_| Closed::All.into()))?;
        Ok((Self { still, ..image }, about))
    }
    /// `device`: what Windows calls a volume that nobody writes to; `drive`: what people call it.
    #[cfg(windows)]
    fn of_device(device: &Path, drive: &Path, looks: Option<&[Position]>) -> Res<(Self, ImageInfo)> {
        let moment = looks.map(|earlier| When { closed: closed(), earlier });
        Self::of_all(Arc::new(Aligned::new(Device::open(device, drive)?)), true, true, moment)
    }
    #[cfg(windows)]
    fn of_disk_in_use(number: u32, source: &Path, looks: Option<&[Position]>) -> Res<(Self, ImageInfo)> {
        let whole = Arc::new(Aligned::new(Device::whole_disk(source)?));
        let all = volumes().map_err(|e| {
            let detail = "Windows does not say which drives there are, and what others write to while this disk is read could be damaged in the image.";
            Error { detail: detail.into(), path: source.into(), ..e }
        })?;
        let ask = |name: String| Volume { places: places_of(&name), paths: paths_of(&name), name };
        let OnDisk { whole: mut found, known, mut in_use } = on_disk(number, all.into_iter().map(ask));
        // If Windows has a volume where nobody here sees a partition, the table is of another kind than those that are known. Then no gap is one for certain.
        let every_gap = !table::look(&*whole)?.layout.has_all(&known);
        // Drives keep their letters, but disks do not keep their numbers. And in the next version the same disk should have the same name.
        let paths = found.iter().flat_map(|(v, _)| v.paths.iter().flatten());
        let letter = paths.filter(|p| p.len() == 3 && p.ends_with(":\\")).min();
        let name = letter.map_or_else(|| name_for(source), |letter| format!("Disk with {}.vhdx", &letter[..1]));
        let copy_all = |found: &[(Volume, _)]| match found {
            [] => Ok(None),
            _ => Shadow::of(&found.iter().map(|(v, _)| v.name.clone()).collect::<Vec<_>>(), source).map(Some),
        };
        let begin = Instant::now();
        let shadow = match copy_all(&found) {
            // A small partition for repairs may have no room for what changes in the meantime, and other systems have their own kinds. But nobody writes to what
            // people do not see, so that is read as it is.
            Err(Fault::Error(e)) if matches!(e.code, Errc::DiskFull | Errc::Unsupported) => {
                found.retain(|(v, _)| v.called().is_some());
                copy_all(&found)?
            }
            shadow => shadow?,
        };
        let copying = begin.elapsed();
        let mut copies: Vec<(u64, Arc<dyn Disk>)> = Vec::new();
        for ((v, place), device) in found.iter().zip(shadow.iter().flat_map(Shadow::devices)) {
            let Some(device) = device else {
                in_use.add_each(v.called());
                continue;
            };
            let copy = Arc::new(Aligned::new(Device::open(device, source)?));
            let size = copy.size().min(place.size);
            copies.add((place.at, Arc::new(Section { disk: copy, at: 0, size })));
        }
        let moment = looks.map(|earlier| When { closed: closed(), earlier });
        let (mut image, about) = Self::of_all(Arc::new(InUse { disk: whole, copies }), false, every_gap, moment)?;
        vhdx::sign(&mut image.head, &in_use);
        // what is not a copy may change at any time
        Ok((Self { still: false, _shadow: shadow, copying, ..image }, ImageInfo { name, in_use, ..about }))
    }
    /// `volume`: it is the copy of one that Windows has made, even if nobody here knows its kind. `every_gap`: with all that belongs to no partition, or else only with its edges and with what says where the partitions
    /// are. If nobody knows what is on the disk, all of it is in the image in any case.
    #[cfg(test)]
    fn of(disk: Arc<dyn Disk>, volume: bool, every_gap: bool) -> Res<(Self, ImageInfo)> {
        Self::of_all(disk, volume, every_gap, None)
    }
    /// The same, and if the next image is to know anything about it: `moment`.
    fn of_all(disk: Arc<dyn Disk>, volume: bool, every_gap: bool, moment: Option<When>) -> Res<(Self, ImageInfo)> {
        let table::Table { layout, sector, places } = table::look(&*disk)?;
        let mut about = ImageInfo { size: disk.size(), ..Default::default() };
        let ids: [_; 5] = new_ids()?;
        let single = volume || layout == Layout::Volume;
        let every_gap = every_gap || layout == Layout::Unknown;
        let whole = table::Part { at: 0, size: disk.size() };
        let parts = match layout {
            _ if single => heap::gather([whole]),
            Layout::Parts(parts) => parts,
            _ => Vec::new(),
        };
        let (mut spaces, mut looks) = (Vec::new(), Vec::new());
        for (i, part) in parts.iter().enumerate() {
            let section = Arc::new(Section { disk: disk.clone(), at: part.at, size: part.size });
            let mut boot = [0; 512];
            if part.size >= 512 {
                section.read(0, &mut boot)?;
            }
            if !Ntfs::is_one(&boot) {
                about.unknown += 1;
                continue;
            }
            let damaged = |e| match e {
                Fault::Damaged => {
                    let place = if single { String::new() } else { format!(" on partition {}", i + 1) };
                    let why =
                        format!("The file system{place} is damaged. Let Windows check and repair it first (chkdsk).");
                    unusable(&why, disk.path())
                }
                e => e,
            };
            let volume_is_copy = volume;
            let look = || {
                let volume = Ntfs::open(section.clone())?;
                let (cluster, mut used) = (volume.cluster, volume.used()?);
                // a virtual PC that was not shut down, for example, or a drive that somebody has pulled out
                let is_known = volume_is_copy || disk.is_copy(part.at) || journal::map_is_complete(&volume)?;
                let gone = if is_known { volume.leave_out(&mut used)? } else { Vec::new() };
                if !is_known {
                    used = Used::all(volume.clusters);
                }
                // whoever reads a volume that others write to may get something that never was there at any one moment
                let is_at_rest =
                    volume_is_copy || disk.is_copy(part.at) || moment.is_some_and(|x| x.closed == Closed::All);
                let moment = moment.filter(|_| is_known && is_at_rest);
                let files: Option<Look> = match moment.map(|moment| since::look(&volume, part.at, moment)) {
                    // it makes no sense, so nothing is known
                    Some(Err(Fault::Damaged)) | None => None,
                    // whoever comes to that place for the image says what becomes of the drive
                    Some(Err(Fault::Error(e))) if is_about_refused(&e) => None,
                    // such as a copy that Windows has given up
                    Some(files) => files?,
                };
                let files = files.map(|files| (Ntfs { disk: volume.disk.clone(), ..volume }, files));
                Ok((Space { at: part.at, cluster, used }, gone, files))
            };
            let (space, gone, files) = look().map_err(damaged)?;
            looks.add_each(files);
            about.free += (space.used.clusters - space.used.count()) * space.cluster;
            for (name, size) in gone {
                about.free -= size;
                about.left_out.add((name, size));
            }
            spaces.add(space);
        }
        about.unknown += u32::from(parts.is_empty());
        if !every_gap && !single {
            /// So much of a gap is taken at both ends of it, for programs that start a PC and for tables, which lie there.
            const EDGE: u64 = 16 * MB;
            let ends = [0].into_iter().chain(parts.iter().map(|p| p.at + p.size));
            let begins = parts.iter().map(|p| p.at).chain([disk.size()]);
            for (from, to) in ends.zip(begins) {
                let (from, to) = ((from + EDGE).next_multiple_of(MB), to.saturating_sub(EDGE) / MB * MB);
                if from < to {
                    let mut used = Used::nothing((to - from) / MB);
                    // Logical partitions have tables of their own, which can stand far in front of them. Without these there would be no such partitions in the image.
                    for place in &places {
                        let (first, end) =
                            (place.at.max(from) - from, (place.at + place.size).min(to).max(from) - from);
                        if first < end {
                            used.set(first / MB, end.div_ceil(MB) - first / MB);
                        }
                    }
                    about.free += (used.clusters - used.count()) * MB;
                    spaces.add(Space { at: from, cluster: MB, used });
                }
            }
            spaces.sort_by_key(|s| s.at);
        }

        let disk = if single {
            let frame = table::frame(disk.size(), sector, [ids[3], ids[4]]);
            spaces.iter_mut().for_each(|s| s.at += MB);
            looks.iter_mut().for_each(|x: &mut (Ntfs, Look)| x.1.volume.move_by(MB));
            Arc::new(Framed { volume: disk, frame })
        } else {
            disk
        };
        let mut image = Self::made(disk, spaces, sector, [ids[0], ids[1], ids[2]])?;
        if moment.is_some() {
            let files: Vec<&Look> = heap::gather(looks.iter().map(|x| &x.1));
            let read = |at: u64, to: &mut [u8]| image.disk.read(at, to);
            image.facts = Facts::of(&files, &image.blocks, |from, to, f| image.each_used(from, to, f), read);
            image.looks = looks;
        }
        about.file_size = image.size();
        Ok((image, about))
    }
    /// The file with a disk of which it is known what is free. `ids`: random numbers for the file and for the disk.
    fn made(disk: Arc<dyn Disk>, spaces: Vec<Space>, sector: u64, ids: [[u8; 16]; 3]) -> Res<Self> {
        if disk.size() > vhdx::LARGEST {
            return Err(unusable("A virtual disk cannot be as large as that.", disk.path()));
        }
        let mut image = Self {
            disk,
            spaces,
            head: Vec::new(),
            blocks: Vec::new(),
            still: true,
            facts: Facts::default(),
            looks: Vec::new(),
            before: Before::default(),
            leaves: Mutex::default(),
            was_read: Vec::new(),
            is_moving: Vec::new(),
            #[cfg(windows)]
            _shadow: None,
            #[cfg(windows)]
            copying: Duration::ZERO,
        };
        for block in 0..image.disk.size().div_ceil(BLOCK) {
            if image.has_something(block * BLOCK) {
                image.blocks.add(block as u32);
            }
        }
        // whole sectors, whatever the file has
        let size = image.disk.size().next_multiple_of(sector);
        image.head = vhdx::head(size, sector, &image.blocks, ids);
        image.was_read = heap::gather(image.blocks.iter().map(|_| AtomicBool::new(false)));
        image.is_moving = heap::gather(image.blocks.iter().map(|_| AtomicBool::new(false)));
        Ok(image)
    }

    /// What the version before has of it, see `Since`.
    fn goes_on_from(&mut self, old: Kept, reads_all: bool) {
        // otherwise a megabyte of the file is none of the disk
        if self.head.len() as u64 % MB == 0 {
            let taken = self.facts.taken(&self.blocks, &old);
            let reasons = self.facts.reasons(&self.blocks, &old, &taken);
            self.before = Before { old, taken, reasons, reads_all, belongs: AtomicBool::new(false) };
        }
    }
    /// For `Known`: why so much had to be read.
    fn reasons(&self) -> Reasons {
        let was_read = |i: &usize| self.before.leaf(*i).is_some() && self.was_read[*i].load(Ordering::Relaxed);
        let stored =
            if self.before.reads_all { 0 } else { (0..self.blocks.len()).filter(was_read).count() as u64 * MB };
        Reasons { stored, ..self.before.reasons }
    }
    /// For `Known`, when the version with it counts: what the next one can know, and how many bytes were not read, compared, and wrong.
    fn known(&self, name: &str) -> Option<(Kept, [u64; 3], Vec<String>)> {
        let leaves = lock(&self.leaves);
        let front = leaves.len().checked_sub(self.blocks.len())?;
        (self.head.len() as u64 == front as u64 * MB).then_some(())?;
        let (mut sums, mut places) = ([0; 3], Vec::new());
        for i in 0..self.blocks.len() {
            let Some((_, then)) = self.before.leaf(i) else { continue };
            // If something has changed since somebody looked at it, the version before wouldn't have been wrong either: that is how it was at that moment.
            if self.before.reads_all && !self.is_moving[i].load(Ordering::Relaxed) {
                sums[1] += MB;
                if leaves[front + i] != then {
                    sums[2] += MB;
                    places.add(self.tell(name, self.blocks[i].into()));
                }
            } else if !self.before.reads_all && !self.was_read[i].load(Ordering::Relaxed) {
                sums[0] += MB;
            }
        }
        // what belongs to another version says nothing about this one
        let belongs = self.before.belongs.load(Ordering::Relaxed);
        let taken = if belongs { &self.before.taken[..] } else { &[] };
        // and what turned out to be wrong is not handed on
        let is_right = |i: usize| self.before.leaf(i).is_none_or(|x| x.1 == leaves[front + i]);
        let taken = heap::gather(taken.iter().enumerate().map(|(i, x)| x.filter(|_| is_right(i))));
        Some((
            self.facts.keep(name, &leaves, &self.blocks, &taken, |i| !self.is_moving[i].load(Ordering::Relaxed)),
            sums,
            places,
        ))
    }
    /// What lies in a megabyte of the disk, in words for the log.
    fn tell(&self, name: &str, megabyte: u64) -> String {
        let here = megabyte * MB..(megabyte + 1) * MB;
        let of = self.looks.iter().find(|(_, x)| x.volume.has(&here));
        format!("{name}, megabyte {megabyte}: {}", of.map_or(String::new(), |(volume, x)| x.tell(volume, here)))
    }

    /// Goes through those stretches of the disk that are not free.
    fn each_used(&self, mut at: u64, end: u64, mut f: impl FnMut(u64, u64)) {
        let end = end.min(self.disk.size());
        let mut i = self.spaces.partition_point(|s| s.end() <= at);
        while at < end {
            let Some(s) = self.spaces.get(i).filter(|s| s.at < end) else { return f(at, end) };
            if at < s.at {
                f(at, s.at);
                at = s.at;
            }
            let stop = end.min(s.end());
            while at < stop {
                let cluster = (at - s.at) / s.cluster;
                let count = s.used.alike(cluster, (stop - s.at).div_ceil(s.cluster));
                let next = (s.at + (cluster + count) * s.cluster).min(stop);
                if s.used.has(cluster) {
                    f(at, next);
                }
                at = next;
            }
            i += 1;
        }
    }
    fn has_something(&self, at: u64) -> bool {
        let mut any = false;
        self.each_used(at, at + BLOCK, |from, to| any |= !self.disk.is_empty(from, to - from));
        any
    }
    /// What the disk has there, with zeros for all that is free.
    fn fill(&self, at: u64, to: &mut [u8]) -> Result {
        /// To read a little too much is quicker than to ask once more.
        const NEAR: u64 = 64 << 10;
        let mut runs: Vec<(u64, u64)> = Vec::new();
        self.each_used(at, at + to.len() as u64, |from, end| runs.add((from, end)));
        let mut done = at;
        let place = |from: u64, end: u64| (from - at) as usize..(end - at) as usize;
        for together in runs.chunk_by(|a, b| b.0 - a.1 < NEAR) {
            let (from, end) = (together[0].0, together.last().unwrap().1);
            to[place(done, from)].fill(0);
            self.disk.read(from, &mut to[place(from, end)])?;
            for gap in together.windows(2) {
                to[place(gap[0].1, gap[1].0)].fill(0);
            }
            done = end;
        }
        to[(done - at) as usize..].fill(0);
        Ok(())
    }
}
impl MadeUp for Image {
    fn is_still(&self) -> bool {
        self.still
    }
    fn size(&self) -> u64 {
        self.head.len() as u64 + self.blocks.len() as u64 * BLOCK
    }
    fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
        let n = self.size().saturating_sub(offset).min(to.len() as u64) as usize;
        let (mut at, mut to) = (offset, &mut to[..n]);
        while !to.is_empty() {
            let part;
            if let Some(head) = self.head.get(at as usize..).filter(|h| !h.is_empty()) {
                (part, to) = to.split_at_mut(head.len().min(to.len()));
                part.copy_from_slice(&head[..part.len()]);
            } else {
                let inside = at - self.head.len() as u64;
                let (i, inside) = ((inside / BLOCK) as usize, inside % BLOCK);
                // blocks that follow each other on the disk as well are read at once
                let follow = self.blocks[i..].windows(2).take_while(|b| b[1] == b[0] + 1).count() as u64;
                let size = ((1 + follow) * BLOCK - inside).min(to.len() as u64);
                (part, to) = to.split_at_mut(size as usize);
                let last = i + ((inside + size - 1) / BLOCK) as usize;
                self.was_read[i..=last].iter().for_each(|x| x.store(true, Ordering::Relaxed));
                self.fill(u64::from(self.blocks[i]) * BLOCK + inside, part)?;
                for block in (i..=last).filter(|i| self.facts.has_parts(*i)) {
                    let from = ((block - i) as u64 * BLOCK).checked_sub(inside).map(|from| from as usize);
                    let all = from.and_then(|from| part.get(from..from + BLOCK as usize));
                    if !all.is_some_and(|all| self.facts.is_steady(block, all)) {
                        self.is_moving[block].store(true, Ordering::Relaxed);
                    }
                }
            }
            at += part.len() as u64;
        }
        Ok(n)
    }
    fn comes_after(&self, size: u64, checksum: u64) {
        let known = &self.before.old.leaves;
        let is_it = !known.is_empty() && known.len() as u64 * MB == size && hash_combine(known, size) == checksum;
        self.before.belongs.store(is_it, Ordering::Relaxed);
    }
    fn as_before(&self, leaf: u64) -> Option<(u64, u64)> {
        let block = leaf.checked_sub(self.head.len() as u64 / MB).filter(|_| !self.before.reads_all)?;
        self.before.leaf(block as usize)
    }
    fn in_place_of(&self, leaf: u64) -> Option<Option<u64>> {
        let (old, front) = (&self.before.old, self.head.len() as u64 / MB);
        if !self.before.belongs.load(Ordering::Relaxed) {
            return None;
        }
        let front_then = (old.leaves.len() - old.blocks.len()) as u64;
        let Some(block) = leaf.checked_sub(front) else { return Some((leaf < front_then).then_some(leaf)) };
        let then = self.blocks.get(block as usize).and_then(|b| old.blocks.binary_search(b).ok());
        Some(then.map(|i| front_then + i as u64))
    }
    fn has_leaves(&self, leaves: &[u64]) {
        *lock(&self.leaves) = heap::copy_of(leaves);
    }
}
/// What `Closed` says of this PC.
#[cfg(windows)]
fn closed() -> Closed {
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME};
    use windows_sys::Win32::System::SystemInformation::GetTickCount64;
    use windows_sys::Win32::System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const TWO_MINUTES: u64 = 120 * 10_000_000;
    /// The one with this number is Windows itself.
    const SYSTEM: u32 = 4;
    let started = now().saturating_sub(unsafe { GetTickCount64() } * 10_000);
    let mut times = [FILETIME::default(); 4];
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, SYSTEM) };
    if process.is_null() {
        return Closed::Unknown;
    }
    let [begin, end, kernel, user] = &mut times;
    let is_there = unsafe { GetProcessTimes(process, begin, end, kernel, user) } != 0;
    unsafe { CloseHandle(process) };
    // When it began is what the clock said then. If that is not what it says now, somebody has set it since, and the times in the journal say nothing.
    let then = u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime);
    if is_there && then.abs_diff(started) < TWO_MINUTES { Closed::Since(then.min(started)) } else { Closed::Unknown }
}

/// The virtual disk with what is on a drive, to be read like a file. See `image()`.
pub fn open(drive: &Path) -> Result<(Arc<dyn MadeUp>, ImageInfo)> {
    let (image, about) = open_it(drive, None)?;
    Ok((Arc::new(image), about))
}
fn open_it(drive: &Path, looks: Option<&[Position]>) -> Result<(Image, ImageInfo)> {
    let open = || {
        let (image, about) = Image::open(drive, looks)?;
        let name = if about.name.is_empty() { name_for(drive) } else { about.name.clone() };
        Ok((image, ImageInfo { name, ..about }))
    };
    attempt(open).map_err(|e| e.into_error(drive))
}

/// Whoever is going to list the files in an image that lies in an archive gets what that takes at once, and not in hundreds of small pieces. An error, or an image that looks different, does no harm: then it just takes longer.
pub fn fetch_lists(file: &Arc<Inside>, path: &Path, stop: &StopToken) -> Res {
    let made = File::made_up(file.clone(), path);
    if !Vhdx::is_one(&made) {
        return Ok(());
    }
    let disk = Arc::new(Vhdx::open(made)?);
    let Layout::Parts(parts) = table::look(&*disk)?.layout else { return Ok(()) };
    for part in parts {
        let mut boot = [0; 512];
        if part.size < 512 || disk.read(part.at, &mut boot).is_err() || !Ntfs::is_one(&boot) {
            continue;
        }
        let volume = Ntfs::open(Arc::new(Section { disk: disk.clone(), at: part.at, size: part.size }))?;
        let in_file = |all: Vec<(u64, u64)>| {
            heap::gather(all.into_iter().flat_map(|(at, size)| disk.places_of(part.at + at, size)))
        };
        file.fetch(in_file(volume.table_places()), stop)?;
        file.fetch(in_file(volume.rights_places()?), stop)?;
    }
    Ok(())
}

/// The volume that is meant, the way Windows wants to have it, if this is not the name of a file: "C:\" for "C:" or "c:\".
fn volume_of(source: &Path) -> Option<String> {
    let name = source.to_str()?;
    let bare = name.trim_end_matches(['\\', '/']);
    let letter = bare.len() == 2 && bare.as_bytes()[0].is_ascii_alphabetic() && bare.ends_with(':');
    let by_number = bare.starts_with(r"\\?\Volume{") && bare.ends_with('}');
    (letter || by_number).then(|| if letter { bare.to_uppercase() + "\\" } else { bare.to_string() + "\\" })
}
/// The disk that is meant, if this is how Windows calls one: 3 for "\\.\PhysicalDrive3".
fn disk_number(source: &Path) -> Option<u32> {
    const BEFORE: &str = r"\\.\PhysicalDrive";
    let (before, number) = source.to_str()?.split_at_checked(BEFORE.len())?;
    let is_one = before.eq_ignore_ascii_case(BEFORE) && number.bytes().all(|b| b.is_ascii_digit());
    if is_one { number.parse().ok() } else { None }
}
/// What the image is called in the archive.
fn name_for(source: &Path) -> String {
    let name = match (volume_of(source), disk_number(source)) {
        (Some(volume), _) if volume.len() == 3 => volume[..1].into(),
        (Some(_), _) => "Volume".into(),
        (None, Some(number)) => format!("Disk {number}"),
        (None, None) => source.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
    };
    format!("{name}.vhdx")
}
/// What Windows says of a volume when a disk that it may lie on is to be read while it is in use.
#[cfg(windows)]
struct Volume {
    name: String,
    places: Result<Vec<Place>>,
    /// Where people see it.
    paths: Result<Vec<String>>,
}
#[cfg(windows)]
impl Volume {
    /// What to call it when somebody may have written to it while it was read, and people have to know. Nobody writes to what people do not see, but as long as Windows does not say so, they may.
    fn called(&self) -> Option<String> {
        match &self.paths {
            Ok(paths) => paths.first().cloned(),
            Err(_) => Some(self.name.clone()),
        }
    }
}
/// The volumes of a disk.
#[cfg(windows)]
#[derive(Default)]
struct OnDisk {
    /// Those that lie on it in one piece, one behind the other. Nothing else can be copied.
    whole: Vec<(Volume, Place)>,
    /// All places on it where Windows has a volume.
    known: Vec<table::Part>,
    /// What cannot be copied, but may be in use: because it is spread over several places, or because Windows does not say where it lies.
    in_use: Vec<String>,
}
#[cfg(windows)]
fn on_disk(number: u32, volumes: impl Iterator<Item = Volume>) -> OnDisk {
    let mut on = OnDisk::default();
    for v in volumes {
        let Ok(places) = &v.places else {
            on.in_use.add(v.called().unwrap_or(v.name));
            continue;
        };
        let here = places.iter().filter(|p| p.disk == number);
        on.known.add_each(here.clone().map(|p| table::Part { at: p.at, size: p.size }));
        match (here.count(), &places[..]) {
            (0, _) => {}
            (_, &[place]) => on.whole.add((v, place)),
            _ => on.in_use.add_each(v.called()),
        }
    }
    on.whole.sort_by_key(|(_, place)| place.at);
    on
}

/// The whole disk that a drive ("C:") lies on, as something to make an image of with `image()`: with the other volumes on it, and with everything that a PC
/// needs to start from it.
pub fn disk_of(drive: &Path) -> Result<PathBuf> {
    if volume_of(drive).is_none() {
        let why = "Only a drive lies on a disk. What is in a file is taken as a whole anyway.";
        return Err(Error::new(Errc::InvalidArgument, why, drive));
    }
    #[cfg(windows)]
    return match volume_of(drive).map(|volume| places_of(&volume)) {
        Some(Err(e)) if e.code != Errc::NotFound => Err(Error { path: drive.into(), ..e }),
        places => match places.and_then(Result::ok).unwrap_or_default()[..] {
            [] => Err(Error::new(Errc::NotFound, "There is no such drive, or it lies on no disk of this PC.", drive)),
            [place] => Ok(format!(r"\\.\PhysicalDrive{}", place.disk).into()),
            _ => Err(Error::new(Errc::Unsupported, "This drive is spread over several disks.", drive)),
        },
    };
    #[cfg(not(windows))]
    Err(Error::new(Errc::Unsupported, "Images of drives that are in use are only made on Windows.", drive))
}

/// Puts images of drives into an archive that keeps versions, as its next version. A drive is a letter ("C:"), a whole disk ("\\.\PhysicalDrive3", see
/// `disk_of()`), or a file that has the contents of a disk or a volume in it: byte by byte, or as a virtual disk (VHDX). An image in the archive is a virtual
/// disk that Windows can open as soon as it has been extracted; what is free on the drive takes no room in there. From that of a whole disk a PC can start.
///
/// For a drive that is in use Windows makes a shadow copy, for which it wants administrator rights.
pub fn image(
    archive: &Path, drives: &[PathBuf], options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<(Stats, Vec<ImageInfo>)> {
    image_since(archive, drives, Since::Nothing, &[], options, progress, stop).map(|(stats, images, _)| (stats, images))
}

/// How much of a drive has to be read for another image of it. The bytes are `Known::bytes` of the image before, just as they were.
#[derive(Clone, Copy, Debug)]
pub enum Since<'a> {
    /// All of it. For a first image, and whenever something could have changed the drive without leaving a trace, such as a power cut.
    Nothing,
    /// Only what may have changed. Whoever passes this vouches for it that Windows was shut down properly every time since then. What else has to be right, the engine finds out
    /// by itself: if these bytes are damaged, or belong to anything but the newest version in this archive, it reads everything.
    Before(&'a [u8]),
    /// All of it, and `Known::missed` says whether `Before` would have missed something.
    Check(&'a [u8]),
}
/// Why an image had to be read again although there is one from before: so many bytes for each reason. It always goes by whole megabytes.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Reasons {
    /// Nothing was there the last time.
    pub new: u64,
    /// Files in there have changed since then, or have moved.
    pub changed: u64,
    /// The last time, somebody had a file open there that he had written to, or had only just written to it.
    pub unsure: u64,
    /// There is something that can change without a sign, such as the registry, or it belongs to no NTFS at all.
    pub always: u64,
    /// The archive has it in too many pieces.
    pub stored: u64,
}
impl Reasons {
    fn add(&mut self, x: &Self) {
        self.new += x.new;
        self.changed += x.changed;
        self.unsure += x.unsure;
        self.always += x.always;
        self.stored += x.stored;
    }
}
/// What the next image of the same drives can start from.
#[derive(Clone, Default, Debug)]
pub struct Known {
    /// For `Since`, and only the engine understands them. They belong to the version that was just made, so they replace those from before, but not until `image_since` has come back
    /// without an error. Empty: nothing is known, and the next image has to read everything.
    pub bytes: Vec<u8>,
    /// So many bytes were taken from the version before without reading them from the drive.
    pub unread: u64,
    /// What could not be taken over. After `Since::Check`, what would not have been.
    pub reasons: Reasons,
    /// So many bytes the next image has to read again only because the journals of the drives don't go back to the start of Windows, and nobody knew an earlier `Position`.
    pub unproven: u64,
    /// After `Since::Check`: so many bytes would have been taken over, and were compared. 0: there was nothing to compare, so `missed` says nothing either.
    pub checked: u64,
    /// After `Since::Check`: so many bytes had changed although nothing said so. Anything but 0 means that versions since the last full one may be damaged.
    pub missed: u64,
    /// Where that is, and whose it is: the megabyte of the disk, and the files in it. For a log that only administrators can read, as names are in there.
    pub missed_at: Vec<String>,
}
/// `image()` for a drive that has an image in the archive already, which doesn't always have to read all of it. `earlier`: from before this start of Windows, and whoever passes them vouches for it that it was shut down properly after that.
pub fn image_since(
    archive: &Path, drives: &[PathBuf], since: Since<'_>, earlier: &[Position], options: &CreateOptions,
    progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<(Stats, Vec<ImageInfo>, Known)> {
    images_since(archive, drives, &|drive| open_it(drive, Some(earlier)), since, options, progress, stop)
}
/// `open_one`: how to get at a drive.
fn images_since(
    archive: &Path, drives: &[PathBuf], open_one: &(dyn Fn(&Path) -> Result<(Image, ImageInfo)> + Sync),
    since: Since<'_>, options: &CreateOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<(Stats, Vec<ImageInfo>, Known)> {
    let about = Mutex::new(Vec::new());
    let images: Mutex<Vec<(String, Arc<Image>)>> = Mutex::default();
    let (old, reads_all) = match since {
        Since::Nothing => (Vec::new(), true),
        Since::Before(x) => (since::read(x), false),
        Since::Check(x) => (since::read(x), true),
    };
    let look = || {
        let mut all = Vec::new();
        for source in drives {
            let (mut made, info) = open_one(source)?;
            if let Some(old) = old.iter().find(|x| x.name == info.name) {
                made.goes_on_from(old.clone(), reads_all);
            }
            if !matches!(since, Since::Check(_)) {
                made.looks = Vec::new();
            }
            let made = Arc::new(made);
            lock(&images).add((info.name.clone(), made.clone()));
            // a file has the time when it was changed, so that nobody reads it again as long as nobody does
            let is_file = volume_of(source).is_none() && disk_number(source).is_none();
            let modified = if is_file { facts_of(source).map_or(0, |x| x.modified) } else { now() };
            all.add(Found {
                source: source.clone(),
                name: info.name.clone(),
                size: made.size(),
                modified,
                attributes: 0x20, // a file like any other
                made: Some(made),
                ..Default::default()
            });
            lock(&about).add(info);
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
        }
        Ok(all)
    };
    let mut stats = versions::keep(archive, &look, options, progress, stop).map_err(|e| {
        // Windows has words of its own for this, and calls the disk by a number. People know it by its letter.
        let images = lock(&images);
        let drive = drives.iter().position(|x| *x == e.path).and_then(|i| images.get(i));
        match drive.filter(|_| is_about_refused(&e)) {
            Some((name, _)) => {
                let name = name.strip_suffix(".vhdx").unwrap_or(name);
                // "Disk with C"
                let letter = name.strip_prefix("Disk with ").unwrap_or(name);
                let which = if letter.len() == 1 { format!("The disk with {letter}:") } else { format!("\"{name}\"") };
                let detail = format!(
                    "{which} can't be read completely, so there's no new backup of it. Copy important files to another disk first."
                );
                Error::new(Errc::Io, &detail, "")
            }
            None => e,
        }
    })?;
    let about = about.into_inner().unwrap_or_else(|e| e.into_inner());
    if stats.stale.is_none() {
        stats.stale = in_use(&about);
    }
    #[cfg(windows)]
    {
        stats.times.shadow_copy = lock(&images).iter().map(|x| x.1.copying.as_secs_f64()).sum();
        stats.times.look = (stats.times.look - stats.times.shadow_copy).max(0.0);
    }
    let mut known = Known::default();
    let mut all = Vec::new();
    for (name, image) in lock(&images).iter() {
        let Some((kept, [unread, checked, missed], places)) = image.known(name) else { continue };
        known.reasons.add(&image.reasons());
        known.missed_at.add_each(places);
        known.unread += unread;
        known.checked += checked;
        known.missed += missed;
        known.unproven += image.facts.unproven(&kept);
        all.add(kept);
    }
    if !all.is_empty() {
        known.bytes = since::write(&all);
    }
    Ok((stats, about, known))
}
/// The first drive that others could write to while it was read. What is in this version of it may be damaged, so an earlier one may be the last good one.
fn in_use(images: &[ImageInfo]) -> Option<PathBuf> {
    images.iter().flat_map(|x| &x.in_use).next().map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    /// A disk in memory, and the size of its sectors.
    pub struct Bytes(pub Vec<u8>, pub u32);
    impl Disk for Bytes {
        fn size(&self) -> u64 {
            self.0.len() as u64
        }
        fn sector(&self) -> u32 {
            self.1
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            let from = self.0.get(at as usize..).and_then(|x| x.get(..to.len()));
            to.copy_from_slice(from.ok_or_else(|| behind_the_end(self.path()))?);
            Ok(())
        }
        fn path(&self) -> &Path {
            Path::new("a disk in memory")
        }
    }

    #[test]
    fn names() {
        for (source, volume, name) in [
            ("C:", Some("C:\\"), "C.vhdx"),
            ("d:\\", Some("D:\\"), "D.vhdx"),
            ("e:/", Some("E:\\"), "E.vhdx"),
            #[cfg(windows)]
            ("C:\\disk.img", None, "disk.vhdx"),
            #[cfg(windows)]
            ("C:disk", None, "disk.vhdx"),
            ("disks/old disk.vhdx", None, "old disk.vhdx"),
            ("\\\\?\\Volume{1-2}\\", Some("\\\\?\\Volume{1-2}\\"), "Volume.vhdx"),
            ("\\\\.\\physicaldrive12", None, "Disk 12.vhdx"),
        ] {
            let path = Path::new(source);
            assert_eq!((volume_of(path).as_deref(), &name_for(path)[..]), (volume, name), "{source}");
        }
    }

    /// Volumes that Linux has made, or Windows.
    pub fn frozen(name: &str) -> Box<dyn Archive> {
        let images = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../furl-tests/tests/images"));
        crate::open(&images.join(name), "", &StopToken::new()).unwrap()
    }

    /// Windows writes into the log of a volume that a file has got a cluster, and into the map only later. So as long as the log isn't finished, a cluster that is free by the map can have a file in it, and the image needs all of them. Once it is finished, what is free is left out.
    #[test]
    fn a_volume_that_was_not_closed() {
        let a = frozen("windows.furl");
        let i = a.entries().iter().position(|e| e.path == "clusters of 4096, sectors of 512.img").unwrap();
        let good = a.read(i as u32, u64::MAX).unwrap();
        let v = Ntfs::open(Arc::new(Bytes(good.clone(), 512))).ok().unwrap();
        let used = v.used().ok().unwrap();
        let place = |file: u64, cluster: u64| {
            let (runs, _) = v.place_of(file).ok().unwrap();
            let run = runs.0.iter().find(|r| r.first + r.count > cluster).unwrap();
            ((run.at.unwrap() + cluster - run.first) * v.cluster) as usize
        };
        // one with something in it, of which the map doesn't know yet
        let has_something = |c: &u64| used.has(*c) && good[(c * v.cluster) as usize..][..4096].iter().any(|b| *b != 0);
        let file = (v.clusters / 2..v.clusters).find(has_something).unwrap();
        let mut volume = good.clone();
        volume[place(ntfs::BITMAP, 0) + file as usize / 8] ^= 1 << (file % 8);
        let in_image = |volume: &[u8], wraps: &dyn Fn(Arc<dyn Disk>) -> (Arc<dyn Disk>, bool)| {
            let (disk, is_copy) = wraps(Arc::new(Bytes(volume.to_vec(), 512)));
            let (image, about) = Image::of(disk, is_copy, true).ok().unwrap();
            let mut all = vec![0; volume.len()];
            image.fill(MB, &mut all).unwrap();
            (all, about)
        };
        let as_file = |disk| (disk, false);
        let at = (file * v.cluster) as usize..((file + 1) * v.cluster) as usize;
        let (closed, about) = in_image(&volume, &as_file);
        assert!(closed[at.clone()] == [0; 4096] && about.free > 0, "nobody uses it");
        // it is being written to
        [0, 1].into_iter().for_each(|page| volume[place(ntfs::LOG, page) + 48 + 14] = 0);
        let (open, about) = in_image(&volume, &as_file);
        assert!(open == volume, "something is missing");
        assert_eq!((about.free, about.left_out.len()), (0, 0));
        // before Windows makes a shadow copy it writes everything down, whatever its log looks like
        assert!(in_image(&volume, &|disk| (disk, true)).0[at] == [0; 4096]);
    }

    #[cfg(windows)]
    /// All the way of a drive that is in use, but for the shadow copy itself: a file takes its place. The driver of a volume says how large it is,
    /// which a file does not, so that NTFS has to.
    #[test]
    fn a_volume() {
        let a = frozen("volumes.furl");
        let folder = std::env::temp_dir().join(format!("furl-volume-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        for (i, e) in a.entries().iter().enumerate().filter(|(_, e)| e.path.ends_with(".img")) {
            let path = folder.join(&e.path);
            std::fs::write(&path, a.read(i as u32, u64::MAX).unwrap()).unwrap();
            let (as_file, about) = Image::open(&path, None).ok().unwrap();
            let (as_volume, same) = Image::of_device(&path, Path::new("X:"), None).ok().unwrap();
            assert_eq!(about, same);
            assert!(about.left_out.len() == 3 && about.free > about.size / 4, "{about:?}");
            assert_eq!(as_file.blocks, as_volume.blocks);
            // all but the table around it, in which there are random numbers
            let size = as_file.disk.size() as usize - 2 * MB as usize;
            let (mut x, mut y) = (vec![1; size], vec![2; size]);
            as_file.fill(MB, &mut x).unwrap();
            as_volume.fill(MB, &mut y).unwrap();
            assert!(x == y && x.iter().any(|b| *b != 0), "{}", e.path);
        }
        std::fs::remove_dir_all(&folder).unwrap();
    }

    /// Which volumes can be copied, and which ones people have to hear of because others may write to them. None may get lost on the way.
    #[test]
    #[cfg(windows)]
    fn volumes_of_a_disk() {
        let place = |disk, at| Place { disk, at, size: 10 };
        let failed = |code| Error { os_code: code, ..Errc::Io.into() };
        let v = |name: &str, places: Result<Vec<Place>>, paths: Result<Vec<&str>>| {
            let paths = paths.map(|all| all.into_iter().map(String::from).collect());
            Volume { name: name.into(), places, paths }
        };
        let all = [
            v("system", Ok(vec![place(2, 50)]), Ok(vec!["C:\\", "D:\\as a folder\\"])),
            v("nobody sees it", Ok(vec![place(2, 5)]), Ok(vec![])),
            v("elsewhere", Ok(vec![place(3, 5)]), Ok(vec!["E:\\"])),
            v("CD", Ok(vec![]), Ok(vec!["F:\\"])),
            v("over two disks", Ok(vec![place(2, 90), place(3, 90)]), Ok(vec!["G:\\"])),
            v("in two parts", Ok(vec![place(2, 70), place(2, 110)]), Ok(vec!["H:\\"])),
            v("in two parts elsewhere", Ok(vec![place(1, 70), place(3, 110)]), Ok(vec!["I:\\"])),
            v("two parts, and nobody sees it", Ok(vec![place(2, 130), place(1, 0)]), Ok(vec![])),
            v("no answer", Err(failed(31)), Ok(vec!["J:\\"])),
            v("no answer, and nobody sees it", Err(failed(5)), Ok(vec![])),
            v("no answer at all", Err(failed(5)), Err(failed(5))),
            v("seen or not", Ok(vec![place(2, 150)]), Err(failed(5))),
            v("seen or not, elsewhere", Ok(vec![place(3, 150)]), Err(failed(5))),
        ];
        let on = on_disk(2, all.into_iter());
        let whole: Vec<_> = on.whole.iter().map(|(v, p)| (&v.name[..], p.at, v.called())).collect();
        let c = |name: &str| Some(name.to_string());
        assert_eq!(
            whole,
            [("nobody sees it", 5, None), ("system", 50, c("C:\\")), ("seen or not", 150, c("seen or not"))]
        );
        assert_eq!(on.in_use, ["G:\\", "H:\\", "J:\\", "no answer, and nobody sees it", "no answer at all"]);
        // an earlier version may be the last good one then
        let image = |in_use: &[String]| ImageInfo { in_use: in_use.to_vec(), ..Default::default() };
        assert_eq!(in_use(&[image(&[]), image(&on.in_use)]), Some("G:\\".into()));
        assert_eq!(in_use(&[image(&[]), image(&[])]), None);
        let known: Vec<_> = on.known.iter().map(|p| p.at).collect();
        assert_eq!(known, [50, 5, 90, 70, 110, 130, 150]);
    }

    /// Of a volume that has a copy nothing is read from the disk itself, and of all that belongs to no partition only the edges come along.
    #[test]
    fn a_disk_in_use() {
        const M: usize = MB as usize;
        let a = frozen("volumes.furl");
        let i = a.entries().iter().position(|e| e.path == "small clusters.img").unwrap();
        let volume = a.read(i as u32, u64::MAX).unwrap();
        // something unknown from 1 to 3 MB, and a volume from 39 MB on, whose partition is a little larger
        let (n, room) = (volume.len(), volume.len().next_multiple_of(M) + M);
        let mut raw: Vec<u8> = (0..39 * M + room + 40 * M).map(|i| (i / 999) as u8 | 1).collect();
        raw[..M].fill(0);
        raw[510..512].copy_from_slice(&[0x55, 0xAA]);
        for (i, kind, from, size) in [(0, 0x0C, M, 2 * M), (1, 7, 39 * M, room)] {
            let e = &mut raw[446 + 16 * i..][..16];
            e[4] = kind;
            e[8..12].copy_from_slice(&((from / 512) as u32).to_le_bytes());
            e[12..].copy_from_slice(&((size / 512) as u32).to_le_bytes());
        }
        // the volume by itself, with zeros for what nobody needs
        let alone = Image::of(Arc::new(Bytes(volume.clone(), 512)), true, true).ok().unwrap();
        let mut right = vec![0; n];
        alone.0.fill(MB, &mut right).unwrap();
        assert!(right != volume && alone.1.left_out.len() == 3);

        let copies: Vec<(u64, Arc<dyn Disk>)> = vec![(39 * MB, Arc::new(Bytes(volume, 512)))];
        let in_use = |copies| Arc::new(InUse { disk: Arc::new(Bytes(raw.clone(), 512)), copies });
        // without the copy it does not even look like a volume
        assert_eq!(Image::of(in_use(Vec::new()), false, false).ok().unwrap().1.unknown, 2);
        let (image, about) = Image::of(in_use(copies), false, false).ok().unwrap();
        assert_eq!((about.unknown, &about.left_out), (1, &alone.1.left_out));
        let mut all = raw.clone();
        all[39 * M..39 * M + n].copy_from_slice(&right);
        // 16 MB at both ends of a gap are taken, all else in it is free
        let end = 39 * M + room;
        let gaps = [19 * M..23 * M, end + 16 * M..all.len() / M * M - 16 * M];
        let free: usize = gaps.iter().map(|g| g.len()).sum();
        assert_eq!(about.free, alone.1.free + free as u64);
        gaps.into_iter().for_each(|gap| all[gap].fill(0));
        let mut to = vec![9; all.len()];
        image.fill(0, &mut to).unwrap();
        assert!(to == all, "something else, from {:?} on", to.iter().zip(&all).position(|(a, b)| a != b));
        // any part of it, over all borders
        for i in 0..300 {
            let size = i * i * 40 % (3 * M);
            let at = if i % 3 == 0 { 39 * M + n - size / 2 } else { i * 7_777_777 % (all.len() - size) };
            let mut to = vec![9; size];
            image.disk.read(at as u64, &mut to).unwrap();
            let from = |x: usize| if (39 * M..39 * M + n).contains(&x) { None } else { Some(raw[x]) };
            assert!(to.iter().enumerate().all(|(k, b)| from(at + k).is_none_or(|x| x == *b)), "{size} at {at}");
            image.fill(at as u64, &mut to).unwrap();
            assert!(to == all[at..at + size], "{size} at {at}");
        }
        assert!(image.disk.read(raw.len() as u64 - 5, &mut [0; 6]).is_err());
    }

    /// A disk with next to nothing on it, as large as anybody wants to have it.
    struct Sparse {
        size: u64,
        there: BTreeMap<u64, Vec<u8>>,
    }
    impl Disk for Sparse {
        fn size(&self) -> u64 {
            self.size
        }
        fn sector(&self) -> u32 {
            512
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            let end = at + to.len() as u64;
            assert!(end <= self.size, "{at}: behind the end");
            to.fill(0);
            for (from, data) in self.there.range(..end) {
                let (first, last) = (at.max(*from), end.min(from + data.len() as u64));
                if first < last {
                    let place = |x: u64, begin: u64| (x - begin) as usize;
                    to[place(first, at)..place(last, at)]
                        .copy_from_slice(&data[place(first, *from)..place(last, *from)]);
                }
            }
            Ok(())
        }
        fn path(&self) -> &Path {
            Path::new("a disk with next to nothing on it")
        }
    }
    /// What comes out of the archive, as a disk again.
    struct Restored(Image);
    impl Disk for Restored {
        fn size(&self) -> u64 {
            self.0.disk.size()
        }
        fn sector(&self) -> u32 {
            512
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            self.0.fill(at, to)
        }
        fn path(&self) -> &Path {
            self.0.disk.path()
        }
    }
    /// The table of a logical partition mostly stands right in front of it, but nothing says that it has to, and a disk that has become larger has the second one of its two tables somewhere in the
    /// middle. Wherever they are, the image has the same partitions, although it leaves out what belongs to none.
    #[test]
    fn the_image_has_the_same_partitions() {
        let mut state = 7u64;
        let mut below = |n: u64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        /// Kind, beginning and size in MB.
        fn sector_with(entries: &[(u8, u64, u64)]) -> Vec<u8> {
            let mut data = vec![0; 512];
            for (i, &(kind, first, size)) in entries.iter().enumerate() {
                let e = &mut data[446 + 16 * i..][..16];
                e[4] = kind;
                e[8..12].copy_from_slice(&((first * MB / 512) as u32).to_le_bytes());
                e[12..].copy_from_slice(&((size * MB / 512) as u32).to_le_bytes());
            }
            data[510..].copy_from_slice(&[0x55, 0xAA]);
            data
        }
        let (mut in_the_middle, mut free) = (0, 0);
        for round in 0..400 {
            let mut there = BTreeMap::new();
            let size = if round % 4 == 0 {
                // of the newer kind, on a disk that was smaller once, but had free room at its end by then
                let table::Frame { mut front, mut back, size } =
                    table::frame((3 + below(60)) * MB, 512, [[1; 16], [2; 16]]);
                let end = size + below(100) * MB;
                let (last, head) = (end / 512 - 1, back.len() - 512);
                let says = |head: &mut [u8], what: &[(usize, u64)]| {
                    what.iter().for_each(|(at, n)| head[*at..*at + 8].copy_from_slice(&n.to_le_bytes()));
                    head[16..20].fill(0);
                    let check = crate::archive::other::crc32(0, &head[..92]);
                    head[16..20].copy_from_slice(&check.to_le_bytes());
                };
                says(&mut front[512..1024], &[(32, last)]);
                says(&mut back[head..], &[(24, last), (72, last - 32)]);
                there.insert(end - back.len() as u64, back);
                there.insert(0, front);
                end + below(300) * MB
            } else {
                // some partitions, and then one with others in it
                let (mut at, mut first) = (1, Vec::new());
                for _ in 0..below(3) {
                    at += below(90);
                    first.push((0x83, at, 1 + below(40)));
                    at += first.last().unwrap().2;
                }
                let begin = at + below(90);
                let mut chain = Vec::new();
                at = begin;
                for _ in 0..1 + below(5) {
                    // a table, and somewhere behind it the partition, unless that has been deleted
                    let (table, from, size) = (at, 1 + below(90), 1 + below(40));
                    at += from + size + below(60);
                    chain.push((table, (!chain.is_empty() && below(4) == 0, from, size)));
                }
                first.push((0x0F, begin, at - begin));
                there.insert(0, sector_with(&first));
                // the first one stands where the partition around them begins, and the others in any order
                for i in (2..chain.len()).rev() {
                    chain.swap(i, 1 + below(i as u64) as usize);
                }
                for (i, &(table, (deleted, from, size))) in chain.iter().enumerate() {
                    let mut entries = if deleted { vec![] } else { vec![(7, from, size)] };
                    entries.extend(chain.get(i + 1).map(|next| (5, next.0 - begin, 1)));
                    there.insert(table * MB, sector_with(&entries));
                }
                at * MB + below(200) * MB
            };
            let tables: Vec<(u64, Vec<u8>)> = there.iter().map(|(at, data)| (*at, data.clone())).collect();
            // what nobody needs, and never in a table
            for i in 1..size / (20 * MB) {
                there.entry(i * 20 * MB + 5000).or_insert(vec![9; 100]);
            }
            let disk = Arc::new(Sparse { size, there });
            let before = table::look(&*disk).ok().unwrap();
            let Layout::Parts(parts) = &before.layout else { panic!("round {round}: {:?}", before.layout) };
            let (image, about) = Image::of(disk.clone(), false, false).ok().unwrap();
            free += about.free;
            let image = Restored(image);
            assert_eq!(table::look(&image).ok().unwrap().layout, before.layout, "round {round}");
            for (at, data) in tables {
                let mut to = vec![1; data.len()];
                image.read(at, &mut to).unwrap();
                assert!(to == data, "round {round}: the table at {} MB is another one", at / MB);
                assert!(image.0.blocks.contains(&((at / BLOCK) as u32)), "round {round}: {} MB is left out", at / MB);
                // further from all partitions and from both ends than what is taken in any case
                let ends = parts.iter().flat_map(|p| [p.at, p.at + p.size]).chain([0, size]);
                in_the_middle += u32::from(ends.map(|x| x.abs_diff(at)).min().unwrap() > 17 * MB);
            }
        }
        assert!(in_the_middle > 100 && free / MB > 10_000, "{in_the_middle} tables, {} MB", free / MB);
    }

    /// Of a disk without a table, or with one that is unknown, nobody can say what is free: also when a whole disk is asked for, of which gaps only come along with their edges.
    #[test]
    fn nothing_is_free_where_nobody_knows_the_table() {
        let mut data: Vec<u8> = (0..45 * MB as usize).map(|i| (i / 999) as u8 | 1).collect();
        data[510..512].copy_from_slice(&[0x55, 0xAA]);
        data[446] = 0x33; // no entry begins like that
        for every_gap in [false, true] {
            let (image, about) = Image::of(Arc::new(Bytes(data.clone(), 512)), false, every_gap).ok().unwrap();
            assert_eq!((about.unknown, about.free), (1, 0), "{every_gap}");
            let mut to = vec![9; data.len()];
            image.fill(0, &mut to).unwrap();
            assert!(to == data, "{every_gap}: something is missing");
        }
    }

    #[test]
    fn a_disk_that_nobody_knows() {
        let mut data = vec![0; 5 * MB as usize + 700];
        data.iter_mut().enumerate().skip(2 * MB as usize).for_each(|(i, b)| *b = (i / 77) as u8 | 1);
        for volume in [false, true] {
            let (image, about) = Image::of(Arc::new(Bytes(data.clone(), 512)), volume, true).ok().unwrap();
            assert_eq!((about.unknown, about.free, about.size), (1, 0, data.len() as u64));
            assert_eq!(about.file_size, image.size());
            // one that begins in the middle has a table around it
            let from = if volume { MB as usize } else { 0 };
            for (at, size) in [(0, 1000), (3 * MB as usize - 10, 20), (5 * MB as usize, 700), (4_000_000, 1_100_000)] {
                let mut to = vec![9; size];
                image.fill((from + at) as u64, &mut to).unwrap();
                assert!(to == data[at..at + size], "{size} at {at}");
            }
            // any part of the file is what it is in all of it
            let mut all = vec![0; image.size() as usize];
            assert_eq!(image.read_at(0, &mut all).unwrap(), all.len());
            for i in 0..200 {
                let (at, size) = (i * 77_777 % all.len(), i * i * 97);
                let mut to = vec![9; size];
                let n = image.read_at(at as u64, &mut to).unwrap();
                assert!(n == size.min(all.len() - at) && to[..n] == all[at..at + n], "{size} at {at}");
            }
        }
    }
}
