//! A whole disk comes back from its image, also onto one of another size.
//!
//! First the new disk is only made up, like everything here: something that is read like a disk, and gets what is on it from the image. `plan` says where the partitions go, `smaller` gives the largest volume its new size, and `table` writes the table once more. If anything stands in the way
//! of that, it is found here, and nobody has written a byte.
//!
//! Only then is it written, and read back.
use core::sync::atomic::Ordering::Relaxed;
#[cfg(any(windows, test))]
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::sync_channel;

use super::ntfs::{Ntfs, sure};
use super::plain::Plain;
use super::plan::{self, Elastic};
use super::smaller::{Known, Resized};
use super::table::{Book, Entry, Kind, Part};
use super::vhdx::{BLOCK, Vhdx};
#[cfg(windows)]
use super::{Aligned, Device};
use super::{Disk, Framed, Image, MB, Section, behind_the_end, lay_over, new_ids, table, unusable};
use crate::archive::inside;
#[cfg(windows)]
use crate::archive::io::drives::{Drive, Taken, Whereabouts, drives_of_windows, is_own, volumes_on, whereabouts};
#[cfg(any(windows, test))]
use crate::archive::io::server_of;
use crate::archive::io::{DAMAGED, File, MadeUp, NewFile, There};
use crate::archive::progress::{Status, reporting};
use crate::base::hash::hash_bytes;
use crate::base::heap::{self, Roomy};
use crate::base::pool::attempt;
use crate::base::{Fault, Res};
use crate::*;

/// Several disks, or parts of them, one behind the other. Where there is none there are zeros.
struct Arranged {
    size: u64,
    /// Where each begins.
    pieces: Vec<(u64, Arc<dyn Disk>)>,
    /// Bytes that are others than those that would be there.
    fixed: Vec<(u64, Vec<u8>)>,
    /// What messages are about.
    old: Arc<dyn Disk>,
}
impl Disk for Arranged {
    fn size(&self) -> u64 {
        self.size
    }
    fn sector(&self) -> u32 {
        self.old.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        let end = at.checked_add(to.len() as u64).filter(|end| *end <= self.size);
        let end = end.ok_or_else(|| behind_the_end(self.path()))?;
        let mut done = at;
        let first = self.pieces.partition_point(|(from, piece)| from + piece.size() <= at);
        for (from, piece) in self.pieces[first..].iter().take_while(|(from, _)| *from < end) {
            let (first, last) = (at.max(*from), end.min(from + piece.size()));
            to[(done - at) as usize..(first - at) as usize].fill(0);
            piece.read(first - from, &mut to[(first - at) as usize..(last - at) as usize])?;
            done = last;
        }
        to[(done - at) as usize..].fill(0);
        lay_over(&self.fixed, at, to);
        Ok(())
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let end = at + size;
        let touches = |from: u64, size: u64| from < end && at < from + size;
        let mut inside = self.pieces.iter().filter(|(from, piece)| touches(*from, piece.size()));
        !self.fixed.iter().any(|(from, x)| touches(*from, x.len() as u64))
            && inside.all(|(from, piece)| {
                let (first, last) = (at.max(*from), end.min(from + piece.size()));
                piece.is_empty(first - from, last - first)
            })
    }
    fn path(&self) -> &Path {
        self.old.path()
    }
}

/// A disk that nobody goes on reading when the job is cancelled.
struct Watched {
    disk: Arc<dyn Disk>,
    stop: StopToken,
}
impl Disk for Watched {
    fn size(&self) -> u64 {
        self.disk.size()
    }
    fn sector(&self) -> u32 {
        self.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if self.stop.stopped() { Err(Errc::Cancelled.into()) } else { self.disk.read(at, to) }
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        self.disk.is_empty(at, size)
    }
    fn path(&self) -> &Path {
        self.disk.path()
    }
}

/// How people are told of sizes, in sentences.
fn gigabytes(bytes: u64) -> String {
    // never less than it is: somebody may buy a drive of that size
    let tenths = bytes.div_ceil(100_000_000);
    if tenths >= 1000 || tenths.is_multiple_of(10) {
        format!("{} GB", tenths.div_ceil(10))
    } else {
        format!("{}.{} GB", tenths / 10, tenths % 10)
    }
}
/// What people call a partition.
fn name_of(kind: Kind, volume: Option<&Ntfs>) -> Res<String> {
    const FOR_START: Kind =
        Kind::New([0x28, 0x73, 0x2A, 0xC1, 0x1F, 0xF8, 0xD2, 0x11, 0xBA, 0x4B, 0x00, 0xA0, 0xC9, 0x3E, 0xC9, 0x3B]);
    const REPAIRS: Kind =
        Kind::New([0xA4, 0xBB, 0x94, 0xDE, 0xD1, 0x06, 0x40, 0x4D, 0xA1, 0x6A, 0xBF, 0xD5, 0x01, 0x79, 0xD6, 0xAC]);
    let label = volume.map_or(Ok(String::new()), Ntfs::label)?;
    Ok(match kind {
        _ if !label.is_empty() => label,
        FOR_START => "EFI system partition".into(),
        _ if kind.is_reserved() => "Microsoft reserved partition".into(),
        REPAIRS | Kind::Old(0x27) => "Windows recovery".into(),
        _ => String::new(),
    })
}

/// The disk in an image, for one of another size. All partitions are there, in their order and with their numbers, and the largest one with NTFS has given or taken the room. `free`: see `RestoreOptions`.
///
/// A larger drive is never refused: whatever it is that may not move, or that nobody understands, everything can stay where it is there, and the rest of the drive is free.
fn arrange(old: Arc<dyn Disk>, size: u64, free: Option<u64>) -> Res<(Arc<dyn Disk>, Vec<RestoredPartition>)> {
    let refuse = |why: &str| {
        let needed = gigabytes(old.size());
        Err(unusable(&format!("{why}, so it needs a drive with at least {needed}."), old.path()))
    };
    let as_it_is = || Arc::new(Arranged { size, pieces: vec![(0, old.clone())], fixed: Vec::new(), old: old.clone() });
    let Some(book) = Book::read(&*old)? else {
        return match size < old.size() {
            true => refuse("Furl doesn't know the partitions on this disk"),
            false => Ok((as_it_is(), Vec::new())),
        };
    };
    let mut about: Vec<RestoredPartition> = Vec::new();
    // what is damaged only counts if there is nothing else, so that people hear why
    let (mut largest, mut damaged) = (None::<usize>, None::<usize>);
    for (i, e) in book.entries.iter().enumerate() {
        let (volume, mut boot) = (part_of(&old, e.part), [0; 512]);
        volume.read(0, &mut boot)?;
        let is_one = Ntfs::is_one(&boot);
        let volume = if is_one { Ntfs::open(volume).ok() } else { None };
        let best = if volume.is_some() { &mut largest } else { &mut damaged };
        if is_one && best.is_none_or(|x| book.entries[x].part.size < e.part.size) {
            *best = Some(i);
        }
        // one that is damaged comes along as it is, and then nobody needs its name
        let name = name_of(e.kind, volume.as_ref()).unwrap_or_default();
        let (number, size) = (e.number as u32 + 1, e.part.size);
        about.add(RestoredPartition { number, name, size_before: size, size, ..Default::default() });
    }
    if size == old.size() {
        return Ok((old, about));
    }
    match rearrange(&old, &book, about.clone(), largest.or(damaged), size, free) {
        Err(Fault::Damaged) if size < old.size() => refuse("Furl can't move the partitions on this disk"),
        Err(Fault::Damaged) => Ok((as_it_is(), about)),
        Err(Fault::Error(e)) if e.code == Errc::Unsupported && size > old.size() => Ok((as_it_is(), about)),
        r => r,
    }
}
/// A partition, like a disk of its own.
fn part_of(disk: &Arc<dyn Disk>, Part { at, size }: Part) -> Arc<dyn Disk> {
    Arc::new(Section { disk: disk.clone(), at, size })
}
/// The same disk with other places for its partitions. `largest`: the volume that gives or takes the room. An error if that does not work, `Fault::Damaged` or `Errc::Unsupported` with the reason.
fn rearrange(
    old: &Arc<dyn Disk>, book: &Book, mut about: Vec<RestoredPartition>, largest: Option<usize>, size: u64,
    free: Option<u64>,
) -> Res<(Arc<dyn Disk>, Vec<RestoredPartition>)> {
    let refuse = |why: String| Err(unusable(&why, old.path()));
    let at_least = || gigabytes(old.size());
    // Dynamic disks, for example, have a list at the very end, which belongs to no partition.
    let both = || if book.has_both() { Some("has two kinds of partition tables") } else { None };
    if let Some(what) = book.entries.iter().find_map(|e| e.kind.holds_on()).or_else(both) {
        return refuse(format!("This image {what}, so it needs a drive with at least {}.", at_least()));
    }

    let parts: Vec<Part> = heap::gather(book.entries.iter().map(|e| e.part));
    let last = parts.last().map_or(0, |p| p.at + p.size);
    // The second table of the newer kind has to fit behind them. Whether anything has to move for that is up to the plan.
    let (old_end, new_end) = (book.end(old.size(), last), book.end(size, last));
    let mut why = String::new();
    let mut known = None;
    if new_end != old_end.max(last)
        && let Some(i) = largest
    {
        match Known::of(part_of(old, parts[i])) {
            Ok(volume) => known = Some((i, volume)),
            Err(Fault::Damaged) => why = "its file system has errors".into(),
            Err(Fault::Error(e)) if e.code == Errc::Unsupported => why = e.detail,
            Err(e) => return Err(e),
        }
    }
    let elastic = known.as_ref().map(|(i, volume)| Elastic {
        which: *i,
        least: volume.least(free).min(parts[*i].size),
        most: volume.most(),
    });
    let new = match plan::places(&parts, (old_end, new_end), elastic) {
        Ok(new) => new,
        Err(missing) => {
            let needed = gigabytes(size + missing);
            return refuse(match largest {
                Some(i) if !why.is_empty() => {
                    let number = about[i].number;
                    format!(
                        "This image needs a drive with at least {needed}. Furl can't make partition {number} smaller, because {why}."
                    )
                }
                _ => format!("This image needs a drive with at least {needed}."),
            });
        }
    };

    // With the older kind of table, the list of systems that can be started says at which byte of the disk a partition begins, and not which number it has. And the program with which the marked partition begins has been told where that is.
    let table::Layout::Parts(all) = table::look(&**old)?.layout else { return Err(Fault::Damaged) };
    let moves = |i: &usize| matches!(book.entries[*i].kind, Kind::Old(_)) && new[*i].at != parts[*i].at;
    for i in (0..parts.len()).filter(moves) {
        let mut why = if book.is_marked(&book.entries[i]) { Some("the PC") } else { None };
        // itself, or those that lie in it
        for part in all.iter().filter(|p| (parts[i].at..parts[i].at + parts[i].size).contains(&p.at)) {
            let (volume, mut boot) = (part_of(old, *part), [0; 512]);
            volume.read(0, &mut boot)?;
            // whoever cannot say it for certain says yes, and nobody can look into what BitLocker has locked
            if &boot[3..11] == b"-FVE-FS-" {
                why = why.or(Some("a Windows that may be on it"));
            }
            if Ntfs::is_one(&boot) && Ntfs::open(volume).and_then(|v| v.starts_a_pc()).unwrap_or(true) {
                why = Some("the Windows on it");
            }
        }
        if let Some(what) = why {
            return refuse(format!(
                "This image needs a drive with at least {}. On a smaller one, partition {} would have to move, and {what} wouldn't start any more.",
                at_least(),
                about[i].number
            ));
        }
    }

    // everything in front of the first change comes along as it is, also what belongs to no partition
    let first = new.iter().zip(&parts).position(|(a, b)| a != b).unwrap_or(parts.len());
    let front = parts.get(first).map_or(last, |p| p.at.min(new[first].at));
    let mut pieces: Vec<(u64, Arc<dyn Disk>)> = vec![(0, part_of(old, Part { at: 0, size: front }))];
    for i in first..parts.len() {
        about[i].size = new[i].size;
        // Windows numbers them by their entries, but leaves out empty ones, and the one that has others in it
        let counts = |e: &&Entry| !matches!(e.kind, Kind::Old(0x05 | 0x0F)) && e.number <= book.entries[i].number;
        if moves(&i) {
            match book.entries[i].kind {
                Kind::Old(0x27) => about[i].recovery_off = Some(book.entries.iter().filter(counts).count() as u32),
                // those that people see, and the one that has others in it
                Kind::Old(1 | 4..=7 | 0x0B | 0x0C | 0x0E | 0x0F) => about[i].other_letter = true,
                _ => {}
            }
        }
        let piece = match known.take_if(|(which, _)| *which == i && new[i].size != parts[i].size) {
            Some((_, volume)) => Resized::new(volume, new[i].size)?,
            None => part_of(old, parts[i]),
        };
        pieces.add((new[i].at, piece));
    }
    let fixed = book.written(&new, size);
    // nobody makes a table that lies among the partitions, but then one of them could come to lie there
    let is_free = |(at, x): &(u64, Vec<u8>)| new.iter().all(|p| at + x.len() as u64 <= p.at || p.at + p.size <= *at);
    sure(fixed.iter().all(is_free))?;
    let disk: Arc<dyn Disk> = Arc::new(Arranged { size, pieces, fixed, old: old.clone() });
    // what somebody finds who knows nothing of all this
    let there = Book::read(&*disk)?.ok_or(Fault::Damaged)?;
    let is_right = |((a, b), part): ((&Entry, &Entry), &Part)| (a.kind, a.number, b.part) == (b.kind, b.number, *part);
    sure(there.entries.len() == new.len() && book.entries.iter().zip(&there.entries).zip(&new).all(is_right))?;
    Ok((disk, about))
}
/// What nobody uses on the volumes of a disk. Where nobody can say that for certain, everything counts as in use.
#[cfg(any(windows, test))]
fn spaces_of(disk: &Arc<dyn Disk>) -> Res<Vec<super::Space>> {
    let (mut spaces, layout) = (Vec::new(), table::look(&**disk)?.layout);
    let parts = if let table::Layout::Parts(parts) = layout { parts } else { Vec::new() };
    for Part { at, size } in parts {
        let look = || {
            let volume = Ntfs::open(Arc::new(Section { disk: disk.clone(), at, size }))?;
            sure(super::journal::map_is_complete(&volume)?)?;
            Ok(super::Space { at, cluster: volume.cluster, used: volume.used()? })
        };
        match look() {
            Ok(space) => spaces.add(space),
            Err(Fault::Damaged) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(spaces)
}

/// Opens an image: a file, one in an archive, or the archive itself if there is only one in it. Also returns the drives in it that were in use when it was made.
fn open_image(path: &Path, options: &RestoreOptions, stop: &StopToken) -> Res<(Arc<dyn Disk>, Vec<String>)> {
    let mut path = path.to_path_buf();
    if path.is_dir() {
        return Err(unusable("This is a folder. Choose the image of a drive, or the archive with it.", &path));
    }
    if path.is_file() && format_of(&path) == Some(Format::Furl) {
        let a = match options.version {
            Some(n) => open_version(&path, &options.password, n, stop),
            None => open(&path, &options.password, stop),
        }?;
        let mut images = a.entries().iter().filter(|e| e.path.to_lowercase().ends_with(".vhdx"));
        match (images.next(), images.next()) {
            (Some(one), None) => path.push(&one.path),
            (None, _) => return Err(unusable("There is no image of a drive in this archive.", &path)),
            _ => {
                return Err(unusable(
                    "There are several images in this archive. Write the name of one behind that of the archive, such as backup.furl/C.vhdx.",
                    &path,
                ));
            }
        }
    }
    let file = match inside::file_at(&path, &options.password, options.version, stop)? {
        Some(made) => File::made_up(made, &path),
        None => File::open(&path)?,
    };
    let (disk, in_use): (Arc<dyn Disk>, _) = if Vhdx::is_one(&file) {
        let mut disk = Vhdx::open(file)?;
        let in_use = core::mem::take(&mut disk.in_use);
        (Arc::new(disk), in_use)
    } else {
        (Arc::new(Plain::new(file)?), Vec::new())
    };
    let disk: Arc<dyn Disk> = Arc::new(Watched { disk, stop: stop.clone() });
    // a volume without a table around it
    let table::Table { layout, sector, .. } = table::look(&*disk)?;
    if layout != table::Layout::Volume {
        return Ok((disk, in_use));
    }
    let frame = table::frame(disk.size(), sector, new_ids()?);
    Ok((Arc::new(Framed { volume: disk, frame }), in_use))
}

/// What is written, piece by piece: from which byte on, and how many.
struct Writing<'a> {
    pieces: Vec<(u64, usize)>,
    read: &'a (dyn Fn(u64, &mut [u8]) -> Result + Sync),
}
impl Writing<'_> {
    /// So much at once.
    const PIECE: usize = 8 << 20;
    /// Stretches, cut into pieces.
    fn of<'a>(stretches: &[(u64, u64)], read: &'a (dyn Fn(u64, &mut [u8]) -> Result + Sync)) -> Writing<'a> {
        let mut pieces = Vec::new();
        for &(from, size) in stretches {
            for at in (0..size).step_by(Self::PIECE) {
                pieces.add((from + at, (size - at).min(Self::PIECE as u64) as usize));
            }
        }
        Writing { pieces, read }
    }
    /// Reads all of it once without writing anything. Every block of an archive has a checksum, so whatever is damaged is found here, and nothing else has to be compared.
    fn try_it(&self, status: &Status, stop: &StopToken) -> Res {
        status.again(Phase::Checking);
        status.bytes_total.store(self.pieces.iter().map(|p| p.1 as u64).sum(), Relaxed);
        let mut data: Vec<u8> = heap::filled(0, Self::PIECE);
        for &(at, size) in &self.pieces {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            (self.read)(at, &mut data[..size])?;
            status.bytes_done.fetch_add(size as u64, Relaxed);
        }
        // whoever cancels it during the last piece wants to keep everything as well
        if stop.stopped() { Err(Fault::Cancelled) } else { Ok(()) }
    }
    /// Writes all of it, reads it back and compares.
    fn run(&self, file: &File, status: &Status, stop: &StopToken) -> Res {
        let sums = self.put(file, status, stop)?;
        self.check(&sums, file, status, stop)
    }
    /// Writes all of it. Returns a checksum for every piece.
    fn put(&self, file: &File, status: &Status, stop: &StopToken) -> Res<Vec<u64>> {
        status.again(Phase::Extracting);
        status.bytes_total.store(self.pieces.iter().map(|p| p.1 as u64).sum(), Relaxed);
        let sums = self.write(file, status, stop)?;
        file.flush()?;
        Ok(sums)
    }
    /// Whether the same can be read there now.
    fn check(&self, sums: &[u64], file: &File, status: &Status, stop: &StopToken) -> Res {
        status.again(Phase::Testing);
        let mut data: Vec<u8> = heap::filled(0, Self::PIECE);
        for (&(at, size), sum) in self.pieces.iter().zip(sums) {
            if stop.stopped() {
                return Err(Fault::Cancelled);
            }
            if file.read_at(at, &mut data[..size])? != size || hash_bytes(&data[..size]) != *sum {
                let why = "What was written is not what can be read there now. The drive or the memory of this PC may be faulty.";
                return Err(Error::new(Errc::Io, why, file.path()).into());
            }
            status.bytes_done.fetch_add(size as u64, Relaxed);
        }
        Ok(())
    }
    /// One thread writes while this one reads what comes next. Returns a checksum for every piece.
    fn write(&self, file: &File, status: &Status, stop: &StopToken) -> Res<Vec<u64>> {
        /// So many pieces there are at a time: one is read, one waits, and one is written.
        const AT_ONCE: usize = 3;
        let mut sums: Vec<u64> = heap::list(self.pieces.len());
        let (read, to_write) = sync_channel::<(u64, usize, Vec<u8>)>(1);
        let (written, free) = sync_channel::<Vec<u8>>(AT_ONCE);
        for _ in 0..AT_ONCE {
            let _ = written.send(heap::filled(0, Self::PIECE));
        }
        let write = move || {
            while let Ok((at, size, data)) = to_write.recv() {
                file.write_at(at, &data[..size])?;
                status.bytes_done.fetch_add(size as u64, Relaxed);
                let _ = written.send(data);
            }
            Ok(())
        };
        std::thread::scope(|scope| {
            // whatever happens, it lets go of both ends, and then the other side does not wait for it any longer
            let writer = std::thread::Builder::new().name("furl restore".into());
            let writer = writer.spawn_scoped(scope, move || attempt(write)).map_err(|_| Fault::NoMemory)?;
            let mut all = || {
                for &(at, size) in &self.pieces {
                    if stop.stopped() {
                        return Err(Fault::Cancelled);
                    }
                    let Ok(mut data) = free.recv() else { break };
                    (self.read)(at, &mut data[..size])?;
                    sums.push(hash_bytes(&data[..size]));
                    if read.send((at, size, data)).is_err() {
                        break;
                    }
                }
                Ok(())
            };
            let done = all();
            drop(read);
            let wrote = writer.join().unwrap_or(Err(Fault::NoMemory));
            // why nothing can be written says more than that there is nobody left who would do it
            wrote.and(done)
        })?;
        Ok(sums)
    }
}
impl Image {
    /// The stretches of the disk, in whole blocks, in which there is anything, also in what a file system calls free: whoever has an image gets back what is in it. `also_zeros`: for a drive that is not empty itself, so that zeros have to be written as well where somebody relies on them.
    fn stretches(&self, also_zeros: bool) -> Vec<(u64, u64)> {
        let (size, mut all) = (Disk::size(&*self.disk), Vec::<(u64, u64)>::new());
        for at in (0..size).step_by(BLOCK as usize) {
            let here = BLOCK.min(size - at);
            let mut is_needed = !self.disk.is_empty(at, here);
            if also_zeros && !is_needed {
                self.each_used(at, at + here, |_, _| is_needed = true);
            }
            match all.last_mut() {
                _ if !is_needed => {}
                Some((from, many)) if *from + *many == at => *many += here,
                _ => all.add((at, here)),
            }
        }
        all
    }
}

/// A drive that nobody else uses while a new disk is written to it. Tests have one in memory.
#[cfg(any(windows, test))]
trait Target {
    /// To write to, and to read from.
    fn drive(&self) -> &File;
    /// Takes the old partitions off it. Nothing has changed before that.
    fn forget(&self);
    /// Windows looks once more which partitions there are.
    fn look_again(&self);
}
#[cfg(windows)]
impl Target for Taken {
    fn drive(&self) -> &File {
        &self.drive
    }
    fn forget(&self) {
        self.forget();
    }
    fn look_again(&self) {
        self.look_again();
    }
}
/// What is known of a drive when something has gone wrong. People decide by that what they do with it, so nobody says more than that.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Left {
    /// Everything is as it was.
    Untouched,
    /// The first write has failed, and something may be different now.
    Unknown,
    /// The old table is gone, and not all of the new disk has been written.
    Unfinished,
    /// All of a part was written, but something else can be read there now, or nothing.
    Unread,
}
#[cfg(any(windows, test))]
impl Left {
    fn says(self) -> &'static str {
        match self {
            Left::Untouched => "Nothing on this drive has changed.",
            Left::Unknown => {
                "The restore didn't finish, and Furl can't tell whether the old partitions on this drive still work."
            }
            Left::Unfinished => {
                "The restore didn't finish. The old partitions on this drive are gone, and the new ones aren't complete."
            }
            Left::Unread => "The check after writing failed, so don't rely on this drive.",
        }
    }
    /// The error for people: what has happened, and what that means for the drive.
    fn with(self, e: Fault, path: &Path) -> Fault {
        let e = as_told(e.into_error(path));
        match e.code {
            // whoever has cancelled it knows why
            Errc::Cancelled => Error::new(e.code, self.says(), path).into(),
            _ => Error::new(Errc::Io, format!("{e} {}", self.says()), path).into(),
        }
    }
}

/// What is written to a drive, in two parts.
#[cfg(any(windows, test))]
struct Parts {
    /// Both ends. Both kinds of tables lie in the first block, and the second one of the newer kind ends with the last sector.
    edges: [(u64, u64); 2],
    /// What there is in between.
    middle: Vec<(u64, u64)>,
}
#[cfg(any(windows, test))]
impl Parts {
    fn of(made: &Image) -> Self {
        let size = Disk::size(&*made.disk);
        let edges = [(0, BLOCK.min(size)), ((size - 1) / BLOCK * BLOCK, (size - 1) % BLOCK + 1)];
        let mut middle = Vec::new();
        for (from, size) in made.stretches(true) {
            let (first, last) = (from.max(edges[0].1), (from + size).min(edges[1].0));
            if first < last {
                middle.add((first, last - first));
            }
        }
        Self { edges, middle }
    }
}
/// Asks whether everything on a drive may go, looks whether the image is good, and puts the new disk there. `take` gets the drive for this process alone. Until the first byte is written, whoever changes their mind still has everything.
#[cfg(any(windows, test))]
fn onto_drive_if_allowed<T: Target>(
    info: &RestoreInfo, made: &Image, options: &RestoreOptions, status: &Status, stop: &StopToken,
    take: impl FnOnce() -> Res<T>,
) -> Res {
    if !(options.confirm)(info) || stop.stopped() {
        return Err(Fault::Cancelled);
    }
    if !options.skip_check {
        let check = || {
            let Parts { edges, mut middle } = Parts::of(made);
            middle.add_each(edges);
            Writing::of(&middle, &|at, to| made.disk.read(at, to)).try_it(status, stop)
        };
        let drive = info.drive.as_ref().map_or(Path::new(""), |d| &d.path);
        attempt(check).map_err(|e| Left::Untouched.with(e, drive))?;
    }
    let target = take()?;
    onto_drive(&target, made, status, stop).map_err(|(left, e)| left.with(e, target.drive().path()))
}
/// Writes all of a disk to a drive on which there may be something else. The first thing that goes is the old table of partitions, and the last thing that comes is the new one. So a drive on which this has broken off is an empty one, for Windows and for people.
#[cfg(any(windows, test))]
fn onto_drive(
    target: &dyn Target, made: &Image, status: &Status, stop: &StopToken,
) -> std::result::Result<(), (Left, Fault)> {
    /// The sector with which everybody begins who wants to know what is on a drive, whatever its size.
    const FIRST: u64 = 4096;
    let drive = target.drive();
    let Parts { edges, middle } = attempt(|| Ok(Parts::of(made))).map_err(|e| (Left::Untouched, e))?;
    let in_edges = || -> Res<Vec<u8>> {
        let mut all: Vec<u8> = heap::filled(0, (edges[0].1 + edges[1].1) as usize);
        let (first, last) = all.split_at_mut(edges[0].1 as usize);
        sure(drive.read_at(edges[0].0, first)? == first.len() && drive.read_at(edges[1].0, last)? == last.len())?;
        Ok(all)
    };
    // all that can be done without writing comes first, memory included
    let prepare = || Ok((in_edges()?, heap::filled(0u8, BLOCK as usize)));
    let (before, zeros) = attempt(prepare).map_err(|e| (Left::Untouched, e))?;
    let read = |at: u64, to: &mut [u8]| made.disk.read(at, to);
    let write = |stretches: &[(u64, u64)]| {
        let all = Writing::of(stretches, &read);
        let sums = attempt(|| all.put(drive, status, stop)).map_err(|e| (Left::Unfinished, e))?;
        attempt(|| all.check(&sums, drive, status, stop)).map_err(|e| match e {
            Fault::Cancelled => (Left::Unfinished, e),
            e => (Left::Unread, e),
        })
    };
    // the last moment for anybody to change their mind
    if stop.stopped() {
        return Err((Left::Untouched, Fault::Cancelled));
    }

    target.forget();
    let erase = || -> Res {
        for (at, size) in edges {
            drive.write_at(at, &zeros[..size as usize])?;
        }
        Ok(drive.flush()?)
    };
    erase().map_err(|e| {
        // a drive that refuses to be written to is what it was, and then that is good to know
        let is_same = attempt(in_edges).is_ok_and(|now| now == before);
        (if is_same { Left::Untouched } else { Left::Unknown }, e)
    })?;
    target.look_again();
    write(&middle)?;
    let done = [edges[1], (FIRST, edges[0].1 - FIRST), (0, FIRST)].into_iter().try_for_each(|s| write(&[s]));
    if done.is_err() {
        // It must not look like a complete one. The second table can be there already.
        let _ = erase();
    }
    target.look_again();
    done
}

/// The drives of this PC, to restore an image to one of them. `image`: where the image is, `Errc::NotFound` if it isn't there. Nothing is restored over that, nor over the Windows that is running.
#[cfg(windows)]
pub fn drives(image: &Path) -> Result<Vec<DriveInfo>> {
    let places = Places::of(image)?;
    // Only administrators can read a drive, and nobody else can restore to one. Whoever does hears of the rest.
    Drive::all().iter().map(|drive| about_drive(drive, &places, what_it_has(drive).ok())).collect()
}
#[cfg(not(windows))]
pub fn drives(_: &Path) -> Result<Vec<DriveInfo>> {
    Err(Error::new(Errc::Unsupported, "Furl can only restore to a drive on Windows. Here it makes a file.", ""))
}
/// Whether there is nothing on a drive that somebody could miss: no partitions at all, or only one that Windows keeps for itself. Windows doesn't show every partition. `drive`: as in `DriveInfo::path`.
#[cfg(windows)]
pub fn is_blank(drive: &Path) -> Result<bool> {
    let number = super::disk_number(drive).ok_or_else(|| Error::new(Errc::InvalidArgument, "", drive))?;
    Ok(volumes_on(number)?.is_empty() && what_it_has(&Drive::with_number(number)?)?.is_blank)
}
/// What must not be erased.
#[cfg(windows)]
struct Places {
    /// The Windows that is running, and whether it can lie on other drives than these.
    windows: Vec<u32>,
    windows_is_made_up: bool,
    /// The image, or the archive that it is in.
    image: Whereabouts,
}
#[cfg(windows)]
impl Places {
    fn of(image: &Path) -> Result<Self> {
        let windows = drives_of_windows()?;
        let windows_is_made_up = windows.iter().any(|n| Drive::with_number(*n).is_ok_and(|d| d.is_made_up()));
        let image = match lies(image) {
            Some(Lies::Here(file)) => whereabouts(file)?,
            Some(Lies::There(server)) => Whereabouts { drives: Vec::new(), is_certain: !is_own(&server) },
            None => return Err(Error::new(Errc::NotFound, "", image)),
        };
        Ok(Self { windows, windows_is_made_up, image })
    }
}
/// Where an image is, as far as its path says.
#[cfg(any(windows, test))]
#[derive(PartialEq, Eq, Debug)]
enum Lies<'a> {
    /// The image itself, or the archive that it is in.
    Here(&'a Path),
    /// On this PC, as somebody says who has mounted it.
    There(SocketAddr),
}
/// None if there is no such thing. The folder in which it would be says nothing then: if somebody has changed drives, "E:\" is there, and what was on it is somewhere else.
#[cfg(any(windows, test))]
fn lies(image: &Path) -> Option<Lies<'_>> {
    for path in image.ancestors() {
        if let Some(server) = server_of(path) {
            return Some(Lies::There(server));
        }
        if path.exists() {
            return (path == image || path.is_file()).then_some(Lies::Here(path));
        }
    }
    None
}
/// Why nobody can restore anything to a drive.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Default)]
struct Stays {
    runs_windows: bool,
    has_image: bool,
    /// A volume lies on this one and on others.
    is_spread: bool,
    is_in_pool: bool,
    is_dynamic: bool,
    /// There is something on it, and nobody knows whether that is a part of the image, or of Windows.
    may_have_image: bool,
    may_run_windows: bool,
}
#[cfg(any(windows, test))]
impl Stays {
    fn why(self) -> Option<&'static str> {
        match self {
            Stays { runs_windows: true, .. } => Some("Windows is running from this drive."),
            Stays { has_image: true, .. } => Some("The image is on this drive."),
            Stays { is_in_pool: true, .. } => Some("This drive is part of a storage pool."),
            Stays { is_dynamic: true, .. } | Stays { is_spread: true, .. } => {
                Some("This is a dynamic disk, which can belong together with other drives.")
            }
            Stays { may_have_image: true, .. } => Some(
                "Furl can't tell whether the image is on this drive. Delete the partitions on the drive first, or copy the image to an ordinary drive.",
            ),
            Stays { may_run_windows: true, .. } => Some(
                "Windows is running from a virtual disk, and Furl can't tell whether that is on this drive. Delete the partitions on the drive first.",
            ),
            _ => None,
        }
    }
}
/// What the table of a drive says, as Windows does not say all of it. On a drive in a storage pool it shows no volume, and asked where a file in the pool lies, it only names the pool.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct HasOnIt {
    /// It is one of several that Windows uses as one (Storage Spaces).
    is_in_pool: bool,
    is_dynamic: bool,
    /// There are no partitions, or only one that Windows keeps for itself.
    is_blank: bool,
}
#[cfg(any(windows, test))]
impl HasOnIt {
    fn of(drive: &dyn Disk) -> Res<Self> {
        if let Some(book) = Book::read(drive)? {
            let any = |is: fn(Kind) -> bool| book.entries.iter().any(|e| is(e.kind));
            let is_blank = book.entries.iter().all(|e| e.kind.is_reserved()) && !book.has_both();
            return Ok(Self { is_in_pool: any(Kind::is_in_pool), is_dynamic: any(Kind::is_dynamic), is_blank });
        }
        // Nothing at all, or an older table without entries. Some file systems begin a little behind the first sector.
        let mut start: Vec<u8> = heap::filled(0, MB.min(drive.size() / 4096 * 4096) as usize);
        drive.read(0, &mut start)?;
        let is_zero = |part: &[u8]| part.iter().all(|b| *b == 0);
        let is_table = start.len() >= 512 && start[510..512] == [0x55, 0xAA] && is_zero(&start[446..510]);
        let is_volume = Ntfs::is_one(&start) || start.get(3..11).is_some_and(|x| x == b"-FVE-FS-");
        Ok(Self { is_in_pool: false, is_dynamic: false, is_blank: is_zero(&start) || is_table && !is_volume })
    }
}
#[cfg(windows)]
fn what_it_has(drive: &Drive) -> Result<HasOnIt> {
    let look = || HasOnIt::of(&Aligned::new(Device::whole_disk(&drive.path)?));
    attempt(look).map_err(|e| e.into_error(&drive.path))
}
/// `has`: None if nobody could read it.
#[cfg(windows)]
fn about_drive(drive: &Drive, places: &Places, has: Option<HasOnIt>) -> Result<DriveInfo> {
    let volumes = volumes_on(drive.number)?;
    let is_blank = volumes.is_empty() && has.is_none_or(|x| x.is_blank);
    let stays = Stays {
        runs_windows: places.windows.contains(&drive.number),
        has_image: places.image.drives.contains(&drive.number),
        is_spread: volumes.iter().any(|v| v.is_spread),
        is_in_pool: has.is_some_and(|x| x.is_in_pool),
        is_dynamic: has.is_some_and(|x| x.is_dynamic),
        may_have_image: !places.image.is_certain && !is_blank,
        may_run_windows: places.windows_is_made_up && !is_blank,
    };
    let seen = volumes.into_iter().flat_map(|mut v| {
        // one that people don't see in Explorer is deleted like any other, so they have to hear of it
        if v.paths.is_empty() {
            v.paths.push(String::new());
        }
        let label = v.label;
        v.paths.into_iter().map(move |path| (path, label.clone()))
    });
    Ok(DriveInfo {
        path: drive.path.clone(),
        model: drive.model.clone(),
        size: drive.size,
        sector: drive.sector,
        serial: drive.serial.clone(),
        is_usb: drive.is_usb(),
        volumes: seen.collect(),
        refused: stays.why().map(String::from),
    })
}

/// Brings back the disk in an image, and gives it another size if it has to have one: then the largest volume with NTFS gives what is missing, or gets what is left over. Everything else stays as it is, and a PC can start from it if it could before.
///
/// `image`: the image itself, or one in an archive ("backup.furl/C.vhdx"). `to`: a new file, which is a virtual disk if its name ends with ".vhdx" and otherwise has the contents of the disk byte by byte, or a whole drive ("\\.\PhysicalDrive3", see `drives()`). That takes administrator rights, and everything
/// on it is deleted. Before anything is written `RestoreOptions::confirm` hears what is going to happen, and can say no. Then everything that will be written is read once, if something else is going to be deleted for it (`RestoreOptions::skip_check`). What has been written is read back and compared.
pub fn restore(
    image: &Path, to: &Path, options: &RestoreOptions, progress: Option<ProgressFn<'_>>, stop: &StopToken,
) -> Result<RestoreInfo> {
    let status = Status::new(Phase::Scanning, stop);
    let work = || -> Res<RestoreInfo> {
        heap::lay_in()?;
        let (old, in_use) = open_image(image, options, stop)?;
        let about = RestoreInfo { size_before: old.size(), in_use, ..Default::default() };
        #[cfg(windows)]
        if let Some(number) = super::disk_number(to) {
            return restore_to_drive(image, number, old, about, options, &status, stop);
        }
        // such as the drives of Linux, which are files for everybody who does not look
        if to.exists() && !to.is_file() {
            return Err(unusable("Furl can only restore to a new file here.", to));
        }
        // a disk has whole sectors, and its second table stands in the last one
        let sector = match old.sector() {
            0 => table::look(&*old)?.sector,
            sector => sector.into(),
        };
        let size = options.size.map_or(old.size(), |size| size / sector * sector);
        let (disk, partitions) = arrange(old.clone(), size, options.free)?;
        let info = RestoreInfo { size, partitions, ..about };
        if !(options.confirm)(&info) {
            return Err(Fault::Cancelled);
        }
        let sector = table::look(&*disk)?.sector;
        let made = Image::made(disk, Vec::new(), sector, new_ids()?)?;
        let is_there = to.exists();
        let new = NewFile::new(to)?;
        let write = |all: Writing| -> Res {
            if is_there && !options.skip_check {
                all.try_it(&status, stop)?;
            }
            all.run(new.file(), &status, stop)
        };
        if to.extension().is_some_and(|x| x.eq_ignore_ascii_case("vhdx")) {
            let read = |at: u64, to: &mut [u8]| match made.read_at(at, to)? {
                n if n == to.len() => Ok(()),
                _ => Err(behind_the_end(image)),
            };
            write(Writing::of(&[(0, MadeUp::size(&made))], &read))?;
        } else {
            new.file().set_sparse();
            new.file().set_size(size)?;
            write(Writing::of(&made.stretches(false), &|at, to| made.disk.read(at, to)))?;
        }
        status.phase(Phase::Finishing);
        new.put_in_place(&[], if options.replace { There::Goes } else { There::Stays })?;
        Ok(RestoreInfo { seconds: status.seconds(), ..info })
    };
    reporting(&status, progress, || attempt(work)).map_err(|e| as_told(e.into_error(image)))
}
/// If an archive is damaged, that is no fault of the disk on which it lies.
fn as_told(e: Error) -> Error {
    if e.os_code == DAMAGED { Error { code: Errc::Corrupt, os_code: 0, ..e } } else { e }
}
#[cfg(windows)]
fn restore_to_drive(
    image: &Path, number: u32, old: Arc<dyn Disk>, about: RestoreInfo, options: &RestoreOptions, status: &Status,
    stop: &StopToken,
) -> Res<RestoreInfo> {
    let drive = Drive::with_number(number)?;
    let refuse = |why: &str| Err(unusable(why, &drive.path));
    // Before anybody is asked whether everything on it may go. And whoever may write to it can read what is on it.
    drive.may_be_written()?;
    let look = || about_drive(&drive, &Places::of(image)?, Some(what_it_has(&drive)?));
    let there = look()?;
    if let Some(why) = &there.refused {
        return refuse(&format!("Furl can't restore to this drive. {why}"));
    }
    if options.size.is_some_and(|size| size != drive.size) {
        return refuse("The size of a drive can't be chosen.");
    }
    let sector = match old.sector() {
        0 => table::look(&*old)?.sector,
        sector => sector.into(),
    };
    if sector != u64::from(drive.sector) {
        return refuse(&format!(
            "This image is from a drive with sectors of {sector} bytes, and this one has {}. Windows couldn't start from it.",
            drive.sector
        ));
    }
    let (disk, partitions) = arrange(old.clone(), drive.size, options.free)?;
    let spaces = spaces_of(&disk)?;
    let made = Image::made(disk, spaces, sector, new_ids()?)?;
    let info = RestoreInfo { size: drive.size, partitions, drive: Some(there.clone()), ..about };
    onto_drive_if_allowed(&info, &made, options, status, stop, || {
        // while somebody was reading that, somebody else may have plugged in another one
        if Drive::with_number(number).ok().as_ref() != Some(&drive) || look().ok().as_ref() != Some(&there) {
            let why = "The drives of this PC have changed in the meantime. Nothing was deleted. Try again.";
            return Err(unusable(why, &drive.path));
        }
        Ok(Taken::take(number)?)
    })?;
    Ok(RestoreInfo { seconds: status.seconds(), ..info })
}
const _: () = assert!(MB == BLOCK);

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, AtomicU64};

    use super::super::tests::Bytes;
    use super::*;
    use crate::base::pool::lock;
    use table::Layout;

    /// What a drive forgets a bit of: nothing, long pieces, or the first sectors, unless they are empty.
    const NOTHING: u32 = 0;
    const LONG: u32 = 1;
    const FIRST: u32 = 2;
    /// A drive in memory.
    struct Memory {
        data: Mutex<Vec<u8>>,
        /// After so many writes nobody can write any more, and after so many reads nobody can read.
        writes: AtomicU32,
        reads: AtomicU32,
        forgets: AtomicU32,
        /// Somebody cancels it when only so many writes are left.
        cancelled: Mutex<Option<(u32, StopToken)>>,
    }
    impl Memory {
        fn new(data: Vec<u8>, writes: u32) -> Arc<Self> {
            Arc::new(Self {
                data: data.into(),
                writes: writes.into(),
                reads: u32::MAX.into(),
                forgets: NOTHING.into(),
                cancelled: Mutex::default(),
            })
        }
        fn data(&self) -> Vec<u8> {
            lock(&self.data).clone()
        }
        /// One less. None if there are no more.
        fn take(left: &AtomicU32) -> Option<u32> {
            left.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1)).ok().map(|n| n - 1)
        }
    }
    impl MadeUp for Memory {
        fn size(&self) -> u64 {
            lock(&self.data).len() as u64
        }
        fn read_at(&self, offset: u64, to: &mut [u8]) -> Result<usize> {
            Self::take(&self.reads).ok_or(Errc::Io)?;
            to.copy_from_slice(&lock(&self.data)[offset as usize..][..to.len()]);
            Ok(to.len())
        }
        fn is_still(&self) -> bool {
            false
        }
        fn write_at(&self, offset: u64, from: &[u8]) -> Result {
            assert!(offset % 512 == 0 && from.len() % 512 == 0, "drives only take whole sectors");
            let left = Self::take(&self.writes).ok_or(Errc::Io)?;
            if let Some((when, stop)) = &*lock(&self.cancelled)
                && left == *when
            {
                stop.stop();
            }
            let mut data = lock(&self.data);
            data[offset as usize..][..from.len()].copy_from_slice(from);
            match self.forgets.load(Relaxed) {
                LONG if from.len() > 3 * MB as usize => data[offset as usize + 2_500_000] ^= 16,
                FIRST if offset == 0 && from.iter().any(|b| *b != 0) => data[3000] ^= 16,
                _ => {}
            }
            Ok(())
        }
        fn flush(&self) -> Result {
            Ok(())
        }
    }
    /// Somebody has taken it. Like Windows, it writes when the partitions go.
    struct Pretended {
        file: File,
        drive: Arc<Memory>,
    }
    impl Pretended {
        fn of(drive: &Arc<Memory>) -> Self {
            Self { file: File::made_up(drive.clone(), Path::new("a drive")), drive: drive.clone() }
        }
    }
    impl Target for Pretended {
        fn drive(&self) -> &File {
            &self.file
        }
        fn forget(&self) {
            let _ = self.drive.write_at(0, &[0; 512]);
        }
        fn look_again(&self) {}
    }
    /// A disk that knows where there is nothing on it, as virtual ones do.
    struct Holes(Bytes);
    impl Disk for Holes {
        fn size(&self) -> u64 {
            self.0.size()
        }
        fn sector(&self) -> u32 {
            512
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            self.0.read(at, to)
        }
        fn is_empty(&self, at: u64, size: u64) -> bool {
            self.0.0[at as usize..(at + size) as usize].iter().all(|b| *b == 0)
        }
        fn path(&self) -> &Path {
            self.0.path()
        }
    }
    /// A disk with a table and two partitions of which nobody knows what they are, but for the gaps between them. `n`: another one each time.
    fn disk(megabytes: u64, n: u8) -> Vec<u8> {
        let size = (megabytes * MB) as usize;
        let table::Frame { front, back, size: framed } =
            table::frame((megabytes - 2) * MB, 512, [[n; 16], [n + 1; 16]]);
        assert_eq!(framed as usize, size);
        let mut all: Vec<u8> = (0..size).map(|i| (i / 999) as u8 ^ n | 1).collect();
        all[..front.len()].copy_from_slice(&front);
        all[size - back.len()..].copy_from_slice(&back);
        all
    }
    fn image_of(disk: &[u8]) -> Image {
        Image::of(Arc::new(Holes(Bytes(disk.to_vec(), 512))), false, true).ok().unwrap().0
    }
    fn restore_onto(drive: &Arc<Memory>, disk: &[u8], stop: &StopToken) -> std::result::Result<(), (Left, Fault)> {
        onto_drive(&Pretended::of(drive), &image_of(disk), &Status::new(Phase::Scanning, stop), stop)
    }
    fn layout(data: &[u8]) -> Layout {
        table::look(&Bytes(data.to_vec(), 512)).ok().unwrap().layout
    }

    /// Whoever says no still has everything, and so does whoever cancels it before the first byte is written: while they are being asked, and while Furl gets the drive for itself.
    #[test]
    fn cancelled_before_the_first_byte() {
        let (old, new) = (disk(12, 20), disk(12, 90));
        for (answer, while_asked) in [(false, false), (true, true), (true, false)] {
            let (drive, stop, mut taken) = (Memory::new(old.clone(), 100), StopToken::new(), false);
            let token = stop.clone();
            let confirm = Arc::new(move |_: &RestoreInfo| {
                if while_asked {
                    token.stop();
                }
                answer
            });
            let (info, options) = (RestoreInfo::default(), RestoreOptions { confirm, ..Default::default() });
            let status = Status::new(Phase::Scanning, &stop);
            let r = onto_drive_if_allowed(&info, &image_of(&new), &options, &status, &stop, || {
                (taken, _) = (true, stop.stop());
                Ok(Pretended::of(&drive))
            });
            let e = r.map_err(|e| e.into_error(Path::new("a drive"))).expect_err("it was cancelled");
            assert_eq!((e.code, taken), (Errc::Cancelled, answer && !while_asked));
            assert!(!taken || e.detail == "Nothing on this drive has changed.", "{e:?}");
            assert_eq!(drive.writes.load(Relaxed), 100, "somebody has written to it");
            assert!(drive.data() == old && layout(&old) != Layout::Unknown);
        }
    }

    /// An image of which one megabyte cannot be read any more, and somebody who cancels when that is asked for.
    struct Broken {
        disk: Holes,
        at: AtomicU64,
        cancels: Option<StopToken>,
    }
    impl Disk for Broken {
        fn size(&self) -> u64 {
            self.disk.size()
        }
        fn sector(&self) -> u32 {
            512
        }
        fn read(&self, at: u64, to: &mut [u8]) -> Result {
            let bad = self.at.load(Relaxed);
            match &self.cancels {
                _ if bad >= at + to.len() as u64 || at >= bad.saturating_add(MB) => {}
                Some(stop) => stop.stop(),
                None => {
                    return Err(Error { code: Errc::Io, os_code: DAMAGED, ..Error::new(Errc::Io, "", "backup.furl") });
                }
            }
            self.disk.read(at, to)
        }
        fn is_empty(&self, at: u64, size: u64) -> bool {
            self.disk.is_empty(at, size)
        }
        fn path(&self) -> &Path {
            self.disk.path()
        }
    }

    /// Wherever the image is damaged, nobody takes the drive, and not one byte of it is different. The same if somebody cancels it while the image is being checked. Whoever skips that learns of it too late.
    #[test]
    fn the_image_is_checked_first() {
        let (old, new) = (disk(12, 20), disk(12, 90));
        let try_it = |bad: u64, cancels: bool, skip_check: bool| {
            let (drive, stop, mut taken) = (Memory::new(old.clone(), 100), StopToken::new(), false);
            let image = Holes(Bytes(new.clone(), 512));
            let image = Arc::new(Broken { disk: image, at: u64::MAX.into(), cancels: cancels.then(|| stop.clone()) });
            let made = Image::of(image.clone(), false, true).ok().unwrap().0;
            image.at.store(bad * MB, Relaxed);
            let options = RestoreOptions { skip_check, ..Default::default() };
            let status = Status::new(Phase::Scanning, &stop);
            let r = onto_drive_if_allowed(&RestoreInfo::default(), &made, &options, &status, &stop, || {
                taken = true;
                Ok(Pretended::of(&drive))
            });
            (r.map_err(|e| e.into_error(Path::new(""))), taken, drive)
        };
        for bad in 0..12 {
            let (r, taken, drive) = try_it(bad, false, false);
            let e = r.expect_err("it is damaged");
            assert_eq!(
                e.to_string(),
                "\"backup.furl\" is damaged. Nothing on this drive has changed.",
                "megabyte {bad}"
            );
            assert!(!taken && drive.data() == old && drive.writes.load(Relaxed) == 100, "megabyte {bad}");

            let (r, taken, drive) = try_it(bad, true, false);
            let e = r.expect_err("it was cancelled");
            assert_eq!((e.code, &e.detail[..]), (Errc::Cancelled, "Nothing on this drive has changed."));
            assert!(!taken && drive.data() == old && drive.writes.load(Relaxed) == 100, "megabyte {bad}");

            let (r, taken, drive) = try_it(bad, false, true);
            let e = r.expect_err("it is damaged").to_string();
            assert!(taken && drive.data() != old && e.ends_with(Left::Unfinished.says()), "megabyte {bad}: {e}");
            assert_eq!(layout(&drive.data()), Layout::Unknown, "megabyte {bad}");
        }
        let (r, taken, drive) = try_it(12, false, false);
        assert!(r.is_ok() && taken && drive.data() == new);
    }

    /// Wherever it breaks off, nobody takes the drive for one that is complete. Windows does not find partitions on it, and if Furl does, they have in them what they should. People hear what is known, and no more.
    #[test]
    fn a_drive_on_which_it_broke_off() {
        let (old, new) = (disk(40, 20), disk(40, 90));
        let mut last = 0;
        for writes in 0.. {
            let drive = Memory::new(old.clone(), writes);
            let r = restore_onto(&drive, &new, &StopToken::new());
            let now = drive.data();
            let Err((left, e)) = r else {
                assert!(now == new && writes > 7, "{writes}");
                last = writes;
                break;
            };
            assert!(matches!(e, Fault::Error(e) if e.code == Errc::Io));
            let is_empty = now[..512] == [0; 512];
            assert!(is_empty || writes == 0 && now == old, "after {writes} writes there is a table");
            // first the partitions go, and then both tables
            let known = match writes {
                0 => Left::Untouched,
                1 | 2 => Left::Unknown,
                _ => Left::Unfinished,
            };
            assert_eq!(left, known, "after {writes} writes");
            if writes >= 3 && layout(&now) != Layout::Unknown {
                let size = MB as usize;
                assert!(now[size..] == new[size..], "after {writes} writes");
            }
        }
        assert!(layout(&new) != Layout::Unknown && last < 20);
    }

    /// Somebody cancels it in the middle. Then there are no partitions on the drive, neither the old ones nor some of the new ones.
    #[test]
    fn cancelled_in_the_middle() {
        let (old, new) = (disk(40, 20), disk(40, 90));
        // three writes erase the old table, five more write what lies between both ends of the disk, and the last three write the ends
        for left in 89..99 {
            let (drive, stop) = (Memory::new(old.clone(), 100), StopToken::new());
            *lock(&drive.cancelled) = Some((left, stop.clone()));
            let r = restore_onto(&drive, &new, &stop);
            assert!(matches!(r, Err((Left::Unfinished, Fault::Cancelled))), "with {left} writes left");
            assert_eq!(layout(&drive.data()), Layout::Unknown, "with {left} writes left");
        }
        // nobody asks any more once all of it is there
        let (drive, stop) = (Memory::new(old, 100), StopToken::new());
        *lock(&drive.cancelled) = Some((88, stop.clone()));
        assert!(restore_onto(&drive, &new, &stop).is_ok() && drive.data() == new);
    }

    /// What is free on a volume is not written at all, but zeros are, where somebody may rely on them: there was something else on the drive.
    #[test]
    fn nothing_of_the_old_drive_is_left() {
        let mut new = disk(24, 1);
        new[5 * MB as usize..9 * MB as usize].fill(0);
        let drive = Memory::new(disk(24, 77), 100);
        assert!(restore_onto(&drive, &new, &StopToken::new()).is_ok());
        assert!(drive.data() == new);
        // a file is empty before, so there they take no room
        let image = image_of(&new);
        let size = |all: &[(u64, u64)]| all.iter().map(|x| x.1).sum::<u64>();
        assert_eq!((size(&image.stretches(true)), size(&image.stretches(false))), (24 * MB, 20 * MB));
    }

    /// A disk with a volume of Windows on it, after `change` has got that, and where its map and both pages at the beginning of its log are. Also returns where the map begins on the disk, and how many clusters it is for.
    fn with_windows(change: impl FnOnce(&mut [u8], usize, [usize; 2])) -> (Vec<u8>, usize, u64) {
        let a = super::super::tests::frozen("windows.furl");
        let i = a.entries().iter().position(|e| e.path == "clusters of 4096, sectors of 512.img").unwrap();
        let volume = a.read(i as u32, u64::MAX).unwrap();
        // files lie everywhere on it, so it gets some room behind them
        let size = volume.len() as u64 + 16 * MB;
        let larger = Resized::new(Known::of(Arc::new(Bytes(volume, 512))).ok().unwrap(), size).ok().unwrap();
        let mut volume = vec![0; larger.size() as usize];
        larger.read(0, &mut volume).unwrap();
        let v = Ntfs::open(Arc::new(Bytes(volume.clone(), 512))).ok().unwrap();
        let place = |file: u64, at: u64| {
            let (runs, _) = v.place_of(file).ok().unwrap();
            let run = runs.0.iter().find(|r| (r.first + r.count) * v.cluster > at).unwrap();
            (run.at.unwrap() * v.cluster + at - run.first * v.cluster) as usize
        };
        let (map, log) = (place(super::super::ntfs::BITMAP, 0), [0, 4096].map(|at| place(super::super::ntfs::LOG, at)));
        change(&mut volume, map, log);
        let frame = table::frame(volume.len() as u64, 512, [[1; 16], [2; 16]]);
        let mut all = vec![0; frame.size as usize];
        all[..frame.front.len()].copy_from_slice(&frame.front);
        all[MB as usize..][..volume.len()].copy_from_slice(&volume);
        let back = all.len() - frame.back.len();
        all[back..].copy_from_slice(&frame.back);
        (all, MB as usize + map, v.clusters)
    }
    /// What a drive has on it after this disk was restored to it. Before, there was something else everywhere.
    fn on_a_used_drive(all: &[u8]) -> Vec<u8> {
        let disk: Arc<dyn Disk> = Arc::new(Holes(Bytes(all.to_vec(), 512)));
        let spaces = spaces_of(&disk).ok().unwrap();
        let made = Image::made(disk, spaces, 512, new_ids().ok().unwrap()).ok().unwrap();
        let (drive, stop) = (Memory::new(vec![0xA5; all.len()], 100_000), StopToken::new());
        let r = onto_drive(&Pretended::of(&drive), &made, &Status::new(Phase::Scanning, &stop), &stop);
        assert!(r.is_ok());
        drive.data()
    }
    /// Where a volume says that nobody uses something, the drive keeps what it had. So that has to be true: what is in use is there, zeros included, and if Windows had changes left to write, its map says less than is in use.
    #[test]
    fn only_what_is_free_stays_as_it_was() {
        const M: usize = MB as usize;
        // a megabyte with nothing but zeros in it, but somebody uses a part of it
        let mut used = 0;
        let (all, map, clusters) = with_windows(|v, map, _| {
            // what is free is empty, as in the images that Furl makes
            for c in 0..v.len() / 4096 {
                if v[map + c / 8] >> (c % 8) & 1 == 0 {
                    v[c * 4096..][..4096].fill(0);
                }
            }
            // and so are the ones beside it, or one of these could be taken for it
            used = (1..).find(|i| v[map + (i - 1) * 32..][..96] == [0; 96]).unwrap() * M;
            v[map + used / 4096 / 8 + 3] |= 1;
        });
        let now = on_a_used_drive(&all);
        assert!(now[M + used..][..M] == [0; M], "zeros that somebody relies on");
        let mut kept = 0;
        for c in 0..clusters as usize {
            let (at, is_used) = (M + c * 4096, all[map + c / 8] >> (c % 8) & 1 != 0);
            let is_same = now[at..][..4096] == all[at..][..4096];
            assert!(is_same || !is_used, "cluster {c} is in use");
            kept += usize::from(!is_same);
        }
        assert!(kept > 256, "nobody had to write all of it");

        // the same map, and a log that somebody still writes to
        let (all, ..) = with_windows(|v, map, log| {
            v[used..][..M].fill(0);
            v[map + used / 4096 / 8..][..32].fill(0);
            log.iter().for_each(|at| v[at + 48 + 14] = 0);
        });
        assert!(on_a_used_drive(&all) == all, "something of the old drive is left");
    }

    /// Something else can be read there than was written, in the middle or in the table, or nothing at all.
    #[test]
    fn a_drive_that_forgets() {
        let (old, new) = (disk(40, 20), disk(40, 90));
        for what in [LONG, FIRST] {
            let drive = Memory::new(old.clone(), 100);
            drive.forgets.store(what, Relaxed);
            let r = restore_onto(&drive, &new, &StopToken::new());
            let Err((Left::Unread, Fault::Error(e))) = r else { panic!("nobody noticed") };
            assert!(e.code == Errc::Io && e.to_string().contains("not what can be read there now"), "{e}");
            assert_eq!(layout(&drive.data()), Layout::Unknown, "it does not look like a complete one");
        }
        for reads in 0.. {
            let drive = Memory::new(old.clone(), 100);
            drive.reads.store(reads, Relaxed);
            let r = restore_onto(&drive, &new, &StopToken::new());
            // it is read twice before the first write, to know later whether anything has changed
            let Err((left, _)) = r else {
                assert!(reads > 8, "{reads}");
                break;
            };
            assert_eq!(left, if reads < 2 { Left::Untouched } else { Left::Unread }, "after {reads} reads");
            assert!(reads >= 2 || drive.data() == old);
            assert!(reads < 2 || layout(&drive.data()) == Layout::Unknown, "after {reads} reads");
        }
    }

    /// Makes the checksums of a table of the newer kind right again.
    fn sum_up(disk: &mut [u8], entries: usize, head: usize) {
        let sum = |data: &[u8]| crate::archive::other::crc32(0, data).to_le_bytes();
        let all = sum(&disk[entries..entries + 128 * 128]);
        disk[head + 88..head + 92].copy_from_slice(&all);
        disk[head + 16..head + 20].fill(0);
        let all = sum(&disk[head..head + 92]);
        disk[head + 16..head + 20].copy_from_slice(&all);
    }
    /// Windows shows nothing on a drive that belongs to a storage pool, as if it was empty, and says of a file in the pool that it lies somewhere else. The image itself may be on it.
    #[test]
    fn a_drive_in_a_storage_pool() {
        const POOL: [u8; 16] = *b"\x8f\xaf\x5c\xe7\x80\xf6\xee\x4c\xaf\xa3\xb0\x01\xe5\x6e\xfc\x2d";
        let good = disk(12, 20);
        let mut pool = good.clone();
        // both tables: where the entries are, and where the head is
        for (entries, head) in [(1024, 512), (good.len() - 33 * 512, good.len() - 512)] {
            pool[entries..entries + 16].copy_from_slice(&POOL);
            sum_up(&mut pool, entries, head);
        }
        let has = |data: &[u8]| HasOnIt::of(&Bytes(data.to_vec(), 512)).ok().unwrap();
        assert!(has(&pool).is_in_pool && !has(&good).is_in_pool && !has(&vec![0; 12 << 20]).is_in_pool);
        // the table in front is damaged
        pool[600] ^= 1;
        assert!(has(&pool).is_in_pool);

        let why = |stays: Stays| stays.why().unwrap_or_default();
        assert_eq!(why(Stays::default()), "");
        for (stays, says) in [
            (Stays { runs_windows: true, ..Default::default() }, "Windows is running from this drive"),
            (Stays { has_image: true, ..Default::default() }, "The image is on this drive"),
            (Stays { is_spread: true, ..Default::default() }, "This is a dynamic disk"),
            (Stays { is_dynamic: true, ..Default::default() }, "This is a dynamic disk"),
            (Stays { may_have_image: true, ..Default::default() }, "can't tell whether the image is on this drive"),
            (Stays { may_run_windows: true, ..Default::default() }, "Windows is running from a virtual disk"),
            (Stays { is_in_pool: true, ..Default::default() }, "is part of a storage pool"),
        ] {
            assert!(why(stays).contains(says), "{says}");
        }
    }

    /// Nobody asks the folder above where an image lies that isn't there: after somebody has changed drives, that can be another drive.
    #[test]
    fn where_an_image_lies() {
        struct Far(SocketAddr);
        impl MadeUp for Far {
            fn size(&self) -> u64 {
                0
            }
            fn read_at(&self, _: u64, _: &mut [u8]) -> Result<usize> {
                Ok(0)
            }
            fn is_still(&self) -> bool {
                true
            }
            fn server(&self) -> Option<SocketAddr> {
                Some(self.0)
            }
        }
        let room = std::env::temp_dir().join(format!("furl-lies-{}", std::process::id()));
        let (folder, archive) = (room.join("Backups"), room.join("Backups").join("Daily.furl"));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&archive, "an archive").unwrap();
        assert_eq!(lies(&folder), Some(Lies::Here(&folder)));
        assert_eq!(lies(&archive.join("C.vhdx")), Some(Lies::Here(&archive)));
        for gone in
            [room.join("Other"), folder.join("Weekly.furl"), room.join("Other").join("Daily.furl").join("C.vhdx")]
        {
            assert_eq!(lies(&gone), None, "{}", gone.display());
        }
        // one on a server has a path here as well, in a folder that is on this PC
        let (far, server) = (folder.join("far").join("Daily.furl"), "192.0.2.7:47820".parse().unwrap());
        crate::mount(&far, Arc::new(Far(server)));
        assert_eq!(lies(&far.join("C.vhdx")), Some(Lies::There(server)));
        crate::unmount(&far);
        assert_eq!(lies(&far.join("C.vhdx")), None);
        std::fs::remove_dir_all(room).unwrap();
    }

    /// If nobody knows on which drives the image really lies, only one with nothing on it can be erased.
    #[test]
    fn a_drive_with_nothing_on_it() {
        const M: usize = MB as usize;
        let has = |data: &[u8]| HasOnIt::of(&Bytes(data.to_vec(), 512)).ok().unwrap();
        let blank = HasOnIt { is_in_pool: false, is_dynamic: false, is_blank: true };
        assert_eq!(has(&vec![0; 12 * M]), blank, "a new one");
        // an older table without partitions, as Windows leaves it when somebody deletes them
        let mut old = vec![0; 12 * M];
        old[..440].fill(0xFA);
        old[510..512].copy_from_slice(&[0x55, 0xAA]);
        assert_eq!(has(&old), blank);
        let with = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut data = old.clone();
            change(&mut data);
            has(&data)
        };
        let entry =
            |kind: u8| with(&|d| d[446..462].copy_from_slice(&[0, 0, 0, 0, kind, 0, 0, 0, 0, 8, 0, 0, 0, 8, 0, 0]));
        assert_eq!(entry(7), HasOnIt { is_blank: false, ..blank });
        assert_eq!(entry(0x42), HasOnIt { is_blank: false, is_dynamic: true, ..blank });
        assert!(!with(&|d| d[3..11].copy_from_slice(b"-FVE-FS-")).is_blank, "locked, without a table");
        // the newer kind: with nothing but what Windows keeps for itself, and with something else
        let frame = |kind: [u8; 16]| {
            let mut data = disk(12, 20);
            for (entries, head) in [(1024, 512), (data.len() - 33 * 512, data.len() - 512)] {
                data[entries..entries + 16].copy_from_slice(&kind);
                sum_up(&mut data, entries, head);
            }
            has(&data)
        };
        assert_eq!(frame(*b"\x16\xe3\xc9\xe3\x5c\x0b\xb8\x4d\x81\x7d\xf9\x2d\xf0\x02\x15\xae"), blank);
        assert_eq!(frame([0; 16]), blank, "no partitions");
        assert_eq!(frame([9; 16]), HasOnIt { is_blank: false, ..blank });
        let dynamic = *b"\xa0\x60\x9b\xaf\x31\x14\x62\x4f\xbc\x68\x33\x11\x71\x4a\x69\xad";
        assert_eq!(frame(dynamic), HasOnIt { is_blank: false, is_dynamic: true, ..blank });
        // a file system without a table, which begins somewhere in the first megabyte
        let mut other = vec![0; 12 * M];
        other[1080] = 0x53;
        assert!(!has(&other).is_blank);
    }

    /// What has happened, and what that means for the drive.
    #[test]
    fn what_people_hear_about_the_drive() {
        let hear = |left: Left, e: Fault| left.with(e, Path::new("a drive")).into_error(Path::new(""));
        for (left, says) in [
            (Left::Untouched, "Nothing on this drive has changed."),
            (Left::Unknown, "Furl can't tell whether the old partitions on this drive still work."),
            (Left::Unfinished, "The old partitions on this drive are gone, and the new ones aren't complete."),
            (Left::Unread, "The check after writing failed, so don't rely on this drive."),
        ] {
            let e = hear(left, Error::new(Errc::AccessDenied, "It is write-protected.", "a drive").into());
            let text = e.to_string();
            assert!(text.contains("It is write-protected. ") && text.ends_with(says), "{text}");
            let e = hear(left, Fault::Cancelled);
            assert!(e.code == Errc::Cancelled && e.detail.ends_with(says), "{e:?}");
        }
        // all the way from a drive that takes no writes
        let (old, new) = (disk(12, 20), disk(12, 90));
        let (drive, stop) = (Memory::new(old.clone(), 0), StopToken::new());
        let status = Status::new(Phase::Scanning, &stop);
        let take = || Ok(Pretended::of(&drive));
        let (info, options) = (RestoreInfo::default(), RestoreOptions::default());
        let r = onto_drive_if_allowed(&info, &image_of(&new), &options, &status, &stop, take);
        let e = r.map_err(|e| e.into_error(Path::new(""))).expect_err("nobody can write to it");
        assert!(e.to_string().ends_with("Nothing on this drive has changed.") && drive.data() == old, "{e}");
    }

    #[test]
    fn sizes_in_sentences() {
        let all = [
            (1, "0.1 GB"),
            (1_000_000_000, "1 GB"),
            (1_000_000_001, "1.1 GB"),
            (48_200_000_000, "48.2 GB"),
            (99_900_000_001, "100 GB"),
            (500_000_000_001, "501 GB"),
        ];
        assert!(all.iter().all(|(n, text)| gigabytes(*n) == *text));
    }
}
