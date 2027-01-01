//! An NTFS volume with another size, as it would be if Windows had made it smaller or larger. It is made up while it is read, so the volume itself stays as it is, and so does the backup that it comes from.
//!
//! **How it gets smaller.** From some cluster on, everything that is in use moves towards the front, in the order in which it lies there, until nothing free is left in between and the last cluster fits. What lies in front of that one stays where it is. So no stretch of a file is ever cut in two, and
//! what an entry says about its places never gets longer: nothing lies further away from anything else than before, so no number needs more bytes. Nobody has to look for room in an entry, or to make new ones. It is also the order in which a backup is read quickly.
//!
//! **What says where something is** and changes along with it: the runs of all attributes, which can stand in several entries of a file (the lists of those do not say where anything lies on the volume); the first sector, and its copy at the end; the copy of the first entries; the map of what is
//! in use. Clusters that the old drive could not read are forgotten: this is another drive.
//!
//! **What else knows places.** The log of a volume that was not closed, see `journal`: such a volume keeps its size. And the older shadow copies of Windows, which it calls restore points: a list of them stands behind the first sector, and says in which bytes of the volume they lie. Windows
//! would go on writing there. So the new volume says that there are none. They would be of no use anyway: when Windows makes a shadow copy it does not look after what is in the earlier ones, and only nonsense is left of them in an image.
//!
//! All of this only happens if everything about the volume is understood: each cluster in use belongs to exactly one file, and the map says the same. Then the new volume has to pass the same test, before anybody writes a byte of it.
use core::ops::Range;
use std::path::Path;
use std::sync::Arc;

use super::ntfs::{
    Attribute, BAD, BITMAP, DATA, LIST, LOG, MIRROR, NUMBER, Ntfs, Run, Runs, TABLE, Used, attributes, mend, number,
    protect, sure, u16_at, u32_at,
};
use super::{Disk, MB, behind_the_end, journal, lay_over};
use crate::base::heap::{self, Roomy};
use crate::base::{Fault, Res};
use crate::{Errc, Error, Result};

/// In front of what Windows keeps about shadow copies. It begins in the volume here, and then says where the list of them is.
const SHADOWS: [u8; 16] =
    [0x6B, 0x87, 0x08, 0x38, 0x76, 0xC1, 0x48, 0x4E, 0xB7, 0xAE, 0x04, 0x04, 0x6E, 0x6C, 0xC7, 0x52];
const ABOUT_SHADOWS: u64 = 0x1E00;
const LIST_OF_SHADOWS: u64 = ABOUT_SHADOWS + 48;
/// So many of the first entries have a copy.
const COPIED: u64 = 4;
/// More clusters than that Windows does not take.
const MOST_CLUSTERS: u64 = u32::MAX as u64;

/// A volume about which everything is understood that its size has to do with.
pub struct Known {
    old: Ntfs,
    /// What is in use and has to come along.
    taken: Used,
    /// So many clusters more Windows has set aside for itself.
    aside: u64,
    map: Runs,
    mirror: Runs,
}
impl Known {
    /// `volume`: from its first sector on. `Fault::Damaged` if something is wrong with it, and `Errc::Unsupported` with the reason if it has to keep its size.
    pub fn of(volume: Arc<dyn Disk>) -> Res<Self> {
        let refuse = |why: &str| Err(Error::new(Errc::Unsupported, why, volume.path()).into());
        let old = Ntfs::open(volume.clone())?;
        if old.version()?[0] != 3 {
            return refuse("its file system comes from another version of Windows");
        }
        let (log, size) = old.place_of(LOG)?;
        if journal::last_of_finished(size, &|at, to| old.read_in(&log, at, to))?.is_none() {
            return refuse("Windows still had changes to write when the image was made");
        }
        let Some(aside) = old.set_aside()? else {
            return refuse("it keeps room for the updates of Windows in a way that Furl doesn't know");
        };
        let (mut taken, bad) = owners(&old)?;
        for run in bad {
            taken.clear(run.at.unwrap_or(0), run.count);
        }
        let ((map, _), (mirror, _)) = (old.place_of(BITMAP)?, old.place_of(MIRROR)?);
        // these are read as entries, as a whole
        let whole = |runs: &Runs| runs.end() * old.cluster % old.entry as u64 == 0;
        sure(whole(&mirror) && whole(&old.table) && taken.has(0))?;
        Ok(Self { old, taken, aside, map, mirror })
    }
    /// So many bytes a partition needs for all this. `free`: so many of them stay free. If nobody says how many, enough for Windows: with less than about 40 MB it cannot make a shadow copy, which the next backup needs, and with less than about 5 MB it does not even start everything that belongs to the volume.
    pub fn least(&self, free: Option<u64>) -> u64 {
        let used = self.taken.count() * self.old.cluster;
        let free = free.unwrap_or((used / 16).clamp(48 * MB, 1024 * MB));
        used.saturating_add(self.aside * self.old.cluster + self.old.sector).saturating_add(free)
    }
    /// So many it can have at most.
    pub fn most(&self) -> u64 {
        MOST_CLUSTERS * self.old.cluster
    }
}

/// Whether anybody uses this entry of the table of files.
fn is_in_use(entry: &[u8]) -> bool {
    &entry[..4] == b"FILE" && entry[22] & 1 != 0
}
/// The file that an entry is about. `number`: that of the entry.
fn file_of(entry: &[u8], number_of: u64) -> Res<u64> {
    // the upper bits say how often that one was used: with them, even the first file of all is not 0
    let base = number(entry, 32, 8)?;
    Ok(if base == 0 { number_of } else { base & NUMBER })
}
/// What is in use, and by whom: every cluster belongs to one file, and to no other, and the map of the volume says the same. Also returns the clusters that the drive cannot read.
fn owners(volume: &Ntfs) -> Res<(Used, Vec<Run>)> {
    /// Packed, encrypted, with holes.
    const KNOWN: usize = 0x0001 | 0x4000 | 0x8000;
    let (mut owned, mut bad) = (Used::nothing(volume.clusters), Vec::new());
    // How often the entry of each file was used, and which files the others say they belong to. An older number means one that is gone.
    let mut files: Vec<u16> = heap::filled(0, volume.entries as usize);
    let mut others: Vec<(u64, u16)> = Vec::new();
    volume.each_entry(&mut |number_of, entry| {
        if !is_in_use(entry) {
            return Ok(());
        }
        mend(entry)?;
        let (file, base) = (file_of(entry, number_of)?, number(entry, 32, 8)?);
        if base == 0 {
            files[number_of as usize] = u16_at(entry, 16)? as u16;
        } else {
            others.add((file, (base >> 48) as u16));
        }
        let all = attributes(entry)?;
        // behind the last one there are eight bytes that say so, and nothing else
        let size: usize = all.iter().map(|a| a.data.len()).sum();
        sure(u32_at(entry, 24)? == u16_at(entry, 20)? + size + 8)?;
        let is_alone = base == 0 && all.iter().all(|a| a.kind != LIST);
        for a in all {
            sure(a.kind % 16 == 0 && (0x10..=0x100).contains(&a.kind) && a.data[8] <= 1)?;
            sure(u16_at(a.data, 12)? & !KNOWN == 0)?;
            if a.is_resident() {
                continue;
            }
            // its name stands in front of what says where it lies, and that gets shorter or longer
            sure(a.name_ends()? <= u16_at(a.data, 32)?)?;
            let places = a.places(volume.clusters)?;
            if a.first_cluster()? == 0 {
                // how much room it has, how much of that counts, and how much of that somebody has written
                let (room, size, written) = (number(a.data, 40, 8)?, number(a.data, 48, 8)?, number(a.data, 56, 8)?);
                let clusters = match () {
                    _ if file == TABLE && a.is(DATA, "") => volume.table.end(),
                    _ if is_alone => places.end(),
                    _ => room / volume.cluster, // the rest of it is somewhere else
                };
                sure(written <= size && size <= room && clusters.checked_mul(volume.cluster) == Some(room))?;
            }
            for run in places.0 {
                let Some(at) = run.at else { continue };
                sure(owned.take(at, run.count))?;
                if file == BAD && a.is(DATA, "$Bad") {
                    bad.add(run);
                }
            }
        }
        Ok(())
    })?;
    sure(others.iter().all(|(file, times)| *times != 0 && files.get(*file as usize) == Some(times)))?;
    sure(owned.is_like(&volume.used()?))?;
    Ok((owned, bad))
}

/// Where everything goes.
struct Moved {
    taken: Used,
    /// What lies in front of this cluster stays where it is. From there on nothing free is left in between.
    from: u64,
    /// How many are taken in front of every `STEP`th cluster.
    before: Vec<u64>,
}
impl Moved {
    const STEP: u64 = 4096;
    /// `clusters`: so many there are afterwards.
    fn new(taken: Used, clusters: u64) -> Res<Self> {
        let old = taken.clusters;
        let (mut before, mut sum) = (Vec::new(), 0);
        for step in (0..=old).step_by(Self::STEP as usize) {
            before.add(sum);
            sum += taken.count_in(step..(step + Self::STEP).min(old));
        }
        // so many can stay free in front of the place where it begins
        let slack = clusters.checked_sub(sum).ok_or(Errc::DiskFull)?;
        let mut x = Self { taken, from: old, before };
        if clusters < old {
            // the free cluster in front of which there are just as many others
            let free = |step: usize| step as u64 * Self::STEP - x.before[step];
            let (mut low, mut high) = (0, x.before.len());
            while high - low > 1 {
                let middle = (low + high) / 2;
                (low, high) = if free(middle) <= slack { (middle, high) } else { (low, middle) };
            }
            let (mut at, mut left) = (low as u64 * Self::STEP, slack - free(low));
            loop {
                let like = x.taken.alike(at, old);
                if !x.taken.has(at) {
                    if like > left {
                        break at += left;
                    }
                    left -= like;
                }
                at += like;
                // there are more free ones than can stay, or it would not get smaller
                sure(at < old)?;
            }
            x.from = at;
        }
        Ok(x)
    }
    /// How many are taken in front of this one.
    fn count(&self, cluster: u64) -> u64 {
        let step = cluster / Self::STEP;
        self.before[step as usize] + self.taken.count_in(step * Self::STEP..cluster)
    }
    /// Behind the last one that is in use, unless something in front of it is free.
    fn end(&self) -> u64 {
        self.from + self.count(self.taken.clusters) - self.count(self.from)
    }
    /// Where these clusters go, which are all taken. They stay together.
    fn place(&self, at: u64, count: u64) -> Res<u64> {
        let place = |c: u64| if c < self.from { c } else { self.from + self.count(c) - self.count(self.from) };
        sure(count != 0 && self.taken.has(at) && self.taken.alike(at, at + count) == count)?;
        Ok(place(at))
    }
    /// Where the contents of a new cluster come from, if anybody uses it, and for how many behind it that goes on in the same way, up to `most`.
    fn origin(&self, cluster: u64, most: u64) -> (Option<u64>, u64) {
        if cluster < self.from {
            let count = self.taken.alike(cluster, (cluster + most).min(self.from));
            return (self.taken.has(cluster).then_some(cluster), count);
        }
        if cluster >= self.end() {
            return (None, most);
        }
        // the one with so many in front of it
        let wanted = cluster - self.from + self.count(self.from);
        let step = self.before.partition_point(|n| *n <= wanted) - 1;
        let at = self.taken.nth(step as u64 * Self::STEP, wanted - self.before[step]);
        (Some(at), self.taken.alike(at, (at + most).min(self.taken.clusters)))
    }
    /// Where something goes and where contents come from are calculated in two ways. Whether both say the same, for every cluster that is in use, and whether all of them still lie in their old order, none over another one. Otherwise files would have the contents of others, and nobody would notice before they are opened.
    fn is_right(&self) -> bool {
        /// So many at once, a number that fits nowhere: whoever reads can begin with any of them.
        const AT_ONCE: u64 = 61;
        let (mut at, mut free) = (0, 0);
        while at < self.taken.clusters {
            let count = self.taken.alike(at, self.taken.clusters);
            if self.taken.has(at) {
                let Ok(place) = self.place(at, count) else { return false };
                let comes_from_there = |i: u64| {
                    let most = AT_ONCE.min(count - i);
                    self.origin(place + i, most) == (Some(at + i), most)
                };
                // the last one as well: it lies next to those of another file
                let mut some = (0..count).step_by(AT_ONCE as usize).chain([count - 1]);
                if place < free || !some.all(comes_from_there) {
                    return false;
                }
                free = place + count;
            }
            at += count;
        }
        true
    }
}

/// What is not read from the old volume, but made anew.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Anew {
    /// Entries of files.
    Table,
    /// Copies of the first ones.
    Mirror,
    /// The map of what is in use.
    Map,
}
/// Clusters of the new volume with such things in them, and from which one of the file on.
struct Stretch {
    place: Range<u64>,
    what: Anew,
    first: u64,
}

/// The volume with its new size.
pub struct Resized {
    known: Known,
    moved: Moved,
    /// Of the new one. Behind these sectors there is one more, with a copy of the first.
    clusters: u64,
    sectors: u64,
    /// Where its map lies, and how many bytes that has.
    map: Runs,
    map_size: u64,
    /// Clusters that nobody had before: the map of a larger volume needs them.
    more: Range<u64>,
    /// In the order in which they lie there.
    stretches: Vec<Stretch>,
    /// Bytes that are others than those that would be there.
    fixed: Vec<(u64, Vec<u8>)>,
}
impl Resized {
    /// `size`: of the partition that it is to have.
    pub fn new(mut known: Known, size: u64) -> Res<Arc<Self>> {
        let (old, sector) = (&known.old, known.old.sector);
        let sectors = (size / sector).checked_sub(1).ok_or(Errc::DiskFull)?;
        let clusters = sectors / (old.cluster / sector);
        sure((1..=MOST_CLUSTERS).contains(&clusters))?;
        // the map, in whole pieces of eight bytes
        let map_size = clusters.div_ceil(64) * 8;
        let needed = map_size.div_ceil(old.cluster);
        let mut map = Runs::default();
        for run in &known.map.0 {
            let stays = needed.saturating_sub(run.first).min(run.count);
            let at = run.at.ok_or(Fault::Damaged)?;
            known.taken.clear(at + stays, run.count - stays);
            if stays != 0 {
                map.0.add(Run { count: stays, ..*run });
            }
        }
        let mut more = old.clusters..old.clusters;
        if map.end() < needed {
            more.end += needed - map.end();
            sure(more.end <= clusters)?;
            map.0.add(Run { first: map.end(), count: needed - map.end(), at: Some(more.start) });
        }
        let moved = Moved::new(known.taken.clone(), clusters)?;
        for run in map.0.iter_mut().filter(|r| r.at != Some(more.start)) {
            run.at = Some(moved.place(run.at.unwrap_or(0), run.count)?);
        }

        let mut stretches = Vec::new();
        for (what, runs, moves) in
            [(Anew::Table, &old.table, true), (Anew::Mirror, &known.mirror, true), (Anew::Map, &map, false)]
        {
            for run in &runs.0 {
                let at = run.at.ok_or(Fault::Damaged)?;
                let at = if moves { moved.place(at, run.count)? } else { at };
                stretches.add(Stretch { place: at..at + run.count, what, first: run.first });
            }
        }
        stretches.sort_unstable_by_key(|s| s.place.start);
        let first = |what| stretches.iter().find(|s| s.what == what && s.first == 0).map(|s| s.place.start);
        let (table, mirror) = first(Anew::Table).zip(first(Anew::Mirror)).ok_or(Fault::Damaged)?;

        let mut boot = heap::filled(0, sector as usize);
        old.disk.read(0, &mut boot)?;
        for (at, n) in [(40, sectors), (48, table), (56, mirror)] {
            boot[at..at + 8].copy_from_slice(&n.to_le_bytes());
        }
        let mut fixed = heap::gather([(0, heap::copy_of(&boot)), (sectors * sector, boot)]);
        let mut about = [0; 16];
        old.disk.read(ABOUT_SHADOWS, &mut about)?;
        if about == SHADOWS {
            fixed.add((LIST_OF_SHADOWS, vec![0; 8]));
        }
        let new = Arc::new(Self { known, moved, clusters, sectors, map, map_size, more, stretches, fixed });
        if !new.more.is_empty() {
            new.has_room()?;
        }
        new.prove()?;
        Ok(new)
    }
    /// A map that gets larger needs more room in its entry as well, which may be full. Whoever reads the new volume would only hear that it is damaged.
    fn has_room(&self) -> Res {
        let size = self.known.old.entries * self.known.old.entry as u64;
        let mut some: Vec<u8> = heap::filled(0, size.min(4 * MB) as usize);
        for at in (0..size).step_by(some.len()) {
            self.table(at, &mut some[..(size - at).min(4 * MB) as usize])?;
        }
        Ok(())
    }
    /// Reads it like any other volume, and wants to know the same of it as of the old one.
    fn prove(self: &Arc<Self>) -> Res {
        let volume = Ntfs::open(self.clone())?;
        let (owned, bad) = owners(&volume)?;
        let all = self.known.taken.count() + self.more.end - self.more.start;
        sure(volume.clusters == self.clusters && bad.is_empty() && owned.count() == all && self.moved.is_right())?;
        // nobody else would look at the copy of the first entries before it is written
        let (mirror, _) = volume.place_of(MIRROR)?;
        let (size, mut all) =
            (COPIED as usize * volume.entry, heap::filled(0u8, (mirror.end() * volume.cluster) as usize));
        volume.read_in(&mirror, 0, &mut all)?;
        let mut first: Vec<u8> = heap::filled(0, size);
        volume.read_in(&volume.table, 0, &mut first)?;
        sure(all.starts_with(&first))
    }

    /// What an attribute of this file says in the new volume. None: the same as in the old one.
    fn changed(&self, file: u64, a: &Attribute) -> Res<Option<Vec<u8>>> {
        let (cluster, mut runs) = (self.known.old.cluster, a.places(self.known.old.clusters)?);
        // how many clusters it has, how many bytes, and how many of these somebody has written
        let mut sizes = None;
        if file == BITMAP && a.is(DATA, "") {
            // nobody has ever seen it in so many pieces that they stand in several entries
            sure(a.first_cluster()? == 0 && runs.end() == self.known.map.end())?;
            sizes = Some((self.map.end(), self.map_size, self.map_size));
            runs = self.map.clone();
        } else if file == BAD && a.is(DATA, "$Bad") {
            // As large as the volume, and nothing of it is stored as long as every cluster can be read.
            sure(a.first_cluster()? == 0)?;
            let (size, written) = (self.clusters * cluster, number(a.data, 56, 8)?);
            let all = written == number(a.data, 48, 8)?;
            sizes = Some((self.clusters, size, if all { size } else { written.min(size) }));
            runs = Runs(heap::gather([Run { first: 0, count: self.clusters, at: None }]));
        } else {
            for run in &mut runs.0 {
                if let Some(at) = &mut run.at {
                    *at = self.moved.place(*at, run.count)?;
                }
            }
        }
        let (code, there) = (runs.code(), a.runs()?);
        if sizes.is_none() && there.starts_with(&code) {
            return Ok(None);
        }
        let from = u16_at(a.data, 32)?;
        let mut data = heap::copy_of(a.data.get(..from).ok_or(Fault::Damaged)?);
        data.add_each(code);
        data.resize(data.len().next_multiple_of(8), 0);
        // only the map of a larger volume can need more room than before
        sure(data.len() <= a.data.len() || !self.more.is_empty() && file == BITMAP)?;
        let size = data.len() as u32;
        data[4..8].copy_from_slice(&size.to_le_bytes());
        if let Some((clusters, size, valid)) = sizes {
            for (at, n) in [(24, clusters - 1), (40, clusters * cluster), (48, size), (56, valid)] {
                data[at..at + 8].copy_from_slice(&n.to_le_bytes());
            }
        }
        Ok(Some(data))
    }
    /// Puts the new places into an entry. If it has none, it stays as it is, to the last byte.
    fn change(&self, number_of: u64, entry: &mut [u8]) -> Res {
        if !is_in_use(entry) {
            return Ok(());
        }
        let mut old = heap::copy_of(entry);
        mend(&mut old)?;
        let (file, begin, used) = (file_of(&old, number_of)?, u16_at(&old, 20)?, u32_at(&old, 24)?);
        let mut new = heap::copy_of(old.get(..begin).ok_or(Fault::Damaged)?);
        let (mut end, mut is_same) = (begin, true);
        for a in attributes(&old)? {
            end += a.data.len();
            match if a.is_resident() { None } else { self.changed(file, &a)? } {
                None => new.add_each(a.data.iter().copied()),
                Some(data) => {
                    is_same = false;
                    new.add_each(data);
                }
            }
        }
        if is_same {
            return Ok(());
        }
        // the mark behind the last one
        new.add_each(old.get(end..used).ok_or(Fault::Damaged)?.iter().copied());
        let size = new.len() as u32;
        new[24..28].copy_from_slice(&size.to_le_bytes());
        entry.copy_from_slice(&old);
        entry[..used].fill(0);
        entry.get_mut(..new.len()).ok_or(Fault::Damaged)?.copy_from_slice(&new);
        protect(entry)
    }
    /// Entries of the table, from any byte on.
    fn table(&self, at: u64, to: &mut [u8]) -> Res {
        let old = &self.known.old;
        self.entries(&old.table, at, to, &|number_of, entry| {
            // what stands behind the last one means nothing
            if number_of < old.entries { self.change(number_of, entry) } else { Ok(()) }
        })
    }
    /// The same of its copy. Windows only looks after the first four. If a cluster has room for more, the others are as old as the volume, and most of them say nothing that is still true.
    fn mirror(&self, at: u64, to: &mut [u8]) -> Res {
        let old = &self.known.old;
        self.entries(&self.known.mirror, at, to, &|number_of, copy| {
            if number_of >= old.entries {
                return Ok(());
            }
            let mut entry: Vec<u8> = heap::filled(0, old.entry);
            old.read_in(&old.table, number_of * old.entry as u64, &mut entry)?;
            if number_of < COPIED || entry == copy {
                self.change(number_of, &mut entry)?;
                copy.copy_from_slice(&entry);
            }
            Ok(())
        })
    }
    fn entries(&self, runs: &Runs, at: u64, to: &mut [u8], change: &dyn Fn(u64, &mut [u8]) -> Res) -> Res {
        let size = self.known.old.entry as u64;
        let (first, last) = (at / size, (at + to.len() as u64).div_ceil(size));
        let mut all: Vec<u8> = heap::filled(0, ((last - first) * size) as usize);
        self.known.old.read_in(runs, first * size, &mut all)?;
        for (number_of, entry) in (first..).zip(all.chunks_exact_mut(size as usize)) {
            change(number_of, entry)?;
        }
        to.copy_from_slice(&all[(at - first * size) as usize..][..to.len()]);
        Ok(())
    }
    /// The map, from any byte on. What is not there any more counts as in use, as Windows has it.
    fn in_use(&self, cluster: u64) -> bool {
        cluster >= self.clusters || self.more.contains(&cluster) || self.moved.origin(cluster, 1).0.is_some()
    }
    fn map(&self, at: u64, to: &mut [u8]) {
        let end = self.moved.end();
        for (at, byte) in (at..).zip(to) {
            let first = at * 8;
            *byte = if at >= self.map_size {
                0
            } else if first + 8 <= self.moved.from {
                self.moved.taken.bits[at as usize]
            } else if first >= self.moved.from && first + 8 <= end {
                0xFF
            } else if first >= end.max(self.moved.from).max(self.more.end) && first + 8 <= self.clusters {
                0 // most of a volume that has become much larger
            } else {
                (0..8).map(|i| u8::from(self.in_use(first + i)) << i).sum()
            };
        }
    }
    /// What comes from the old volume, up to `to.len()` bytes that all lie in clusters.
    fn copy(&self, mut at: u64, mut to: &mut [u8]) -> Res {
        let size = self.known.old.cluster;
        while !to.is_empty() {
            let (cluster, inside) = (at / size, at % size);
            let (origin, count) = self.moved.origin(cluster, (inside + to.len() as u64).div_ceil(size));
            let part;
            (part, to) = to.split_at_mut((count * size - inside).min(to.len() as u64) as usize);
            match origin {
                Some(from) => self.known.old.disk.read(from * size + inside, part)?,
                None => part.fill(0),
            }
            at += part.len() as u64;
        }
        Ok(())
    }
    fn fill(&self, mut at: u64, mut to: &mut [u8]) -> Res {
        let size = self.known.old.cluster;
        let all = self.clusters * size;
        while !to.is_empty() {
            let next = self.stretches.partition_point(|s| s.place.end * size <= at);
            let next = self.stretches.get(next);
            let (stretch, border) = match next {
                _ if at >= all => (None, u64::MAX),
                Some(s) if s.place.start * size <= at => (Some(s), s.place.end * size),
                next => (None, next.map_or(all, |s| s.place.start * size)),
            };
            let part;
            (part, to) = to.split_at_mut((border - at).min(to.len() as u64) as usize);
            match stretch {
                Some(s) => {
                    let inside = at - s.place.start * size + s.first * size;
                    match s.what {
                        Anew::Table => self.table(inside, part)?,
                        Anew::Mirror => self.mirror(inside, part)?,
                        Anew::Map => self.map(inside, part),
                    }
                }
                None if at < all => self.copy(at, part)?,
                None => part.fill(0),
            }
            at += part.len() as u64;
        }
        Ok(())
    }
}
impl Disk for Resized {
    fn size(&self) -> u64 {
        (self.sectors + 1) * self.known.old.sector
    }
    fn sector(&self) -> u32 {
        self.known.old.disk.sector()
    }
    fn read(&self, at: u64, to: &mut [u8]) -> Result {
        if at.checked_add(to.len() as u64).is_none_or(|end| end > self.size()) {
            return Err(behind_the_end(self.path()));
        }
        self.fill(at, to).map_err(|e| e.into_error(self.path()))?;
        lay_over(&self.fixed, at, to);
        Ok(())
    }
    fn is_empty(&self, at: u64, size: u64) -> bool {
        let cluster = self.known.old.cluster;
        let (end, all) = (at + size, self.clusters * cluster);
        let touches = |from: u64, to: u64| from < end && at < to;
        let is_anew = |s: &Stretch| touches(s.place.start * cluster, s.place.end * cluster);
        if self.stretches.iter().any(is_anew)
            || self.fixed.iter().any(|(from, x)| touches(*from, from + x.len() as u64))
        {
            return false;
        }
        let (mut next, last) = (at / cluster, end.min(all).div_ceil(cluster));
        while next < last {
            let (origin, count) = self.moved.origin(next, last - next);
            if origin.is_some_and(|from| !self.known.old.disk.is_empty(from * cluster, count * cluster)) {
                return false;
            }
            next += count;
        }
        true
    }
    fn path(&self) -> &Path {
        self.known.old.disk.path()
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{Bytes, frozen};
    use super::*;

    /// Everything that somebody can ask of it, compared with what one gets who goes through all clusters one by one.
    #[test]
    fn where_everything_goes() {
        let mut state = 11u64;
        let mut below = |n: u64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) % n
        };
        let mut moved = 0;
        for round in 0..600 {
            let old = 1 + below(if round % 3 == 0 { 40_000 } else { 300 });
            let mut taken = Used::nothing(old);
            // long stretches, short ones, nearly nothing and nearly everything
            let (long, gap) = (1 + below(900), 1 + below(900));
            let mut at = below(3) * below(gap);
            while at < old {
                let count = (1 + below(long)).min(old - at);
                taken.set(at, count);
                at += count + 1 + below(gap);
            }
            let all: Vec<u64> = (0..old).filter(|&c| taken.has(c)).collect();
            let many = all.len() as u64;
            let new = match below(4) {
                0 => many,
                1 => old,
                2 => old + below(500),
                _ => many + below(old - many + 1),
            };
            if many > 0 {
                assert!(
                    matches!(Moved::new(taken.clone(), many - 1), Err(Fault::Error(e)) if e.code == Errc::DiskFull)
                );
            }
            let m = Moved::new(taken, new).ok().unwrap();
            assert!(m.is_right() && m.end() <= new.max(m.from) && (new < old || m.from == old), "round {round}");
            // from there on they lie one behind the other, and in front of it nothing has moved
            let mut next = m.from;
            let mut comes_from = vec![None; new as usize];
            for &c in &all {
                let want = if c < m.from {
                    c
                } else {
                    next += 1;
                    next - 1
                };
                moved += u32::from(want != c);
                assert_eq!(m.place(c, 1).ok(), Some(want), "round {round}: {c}");
                assert!(want <= c, "nothing moves towards the end");
                comes_from[want as usize] = Some(c);
            }
            assert_eq!(next, m.end());
            // not one of them could stay where it is instead: with the next one there would be one too many
            assert!(
                new >= old || next == new || m.from >= new,
                "round {round}: {} of {old} to {new}, from {}",
                many,
                m.from
            );
            let mut c = 0;
            while c < new {
                let most = 1 + below(200);
                let (origin, count) = m.origin(c, most.min(new - c));
                assert!((1..=most).contains(&count), "round {round}");
                for i in 0..count {
                    assert_eq!(comes_from[(c + i) as usize], origin.map(|o| o + i), "round {round}: {c} and {i}");
                }
                c += count;
            }
            // whole stretches stay together
            for together in all.chunk_by(|a, b| a + 1 == *b) {
                let place = m.place(together[0], together.len() as u64).ok().unwrap();
                assert_eq!(m.place(*together.last().unwrap(), 1).ok(), Some(place + together.len() as u64 - 1));
            }
        }
        assert!(moved > 10_000, "{moved}");
    }

    /// One step that counts wrong, and files would have the contents of others.
    #[test]
    fn both_ways_say_the_same() {
        let mut taken = Used::nothing(40_000);
        (0..40_000).step_by(20).for_each(|at| taken.set(at, 10));
        let moved = || Moved::new(taken.clone(), 26_000).ok().unwrap();
        assert!(moved().is_right() && moved().from < 10 * Moved::STEP && moved().from > 2 * Moved::STEP);
        // behind the last step there is nothing that could be in the way
        for step in moved().from as usize / Moved::STEP as usize + 1..9 {
            for wrong in [1, u64::MAX] {
                let mut m = moved();
                m.before[step] = m.before[step].wrapping_add(wrong);
                assert!(!m.is_right(), "step {step}");
            }
        }
        // Nothing lies in some of the steps, so nobody who asks where something goes looks at them. With such a mistake only the last cluster in front of them would have the contents of another one.
        let mut taken = Used::nothing(40_000);
        [(0, 5000), (6000, 3000), (30_000, 5000)].into_iter().for_each(|(at, count)| taken.set(at, count));
        let mut m = Moved::new(taken, 13_500).ok().unwrap();
        assert!(m.is_right() && m.from < 6000 && m.before[3] == m.before[4]);
        m.before[3] -= 1;
        assert!(!m.is_right());
    }

    /// The new volume has to pass the same test as the old one. If anything in here was wrong, that would notice it, whatever it is.
    #[test]
    fn mistakes_are_noticed() {
        let a = frozen("windows.furl");
        let name = "clusters of 4096, sectors of 512.img";
        let data = a.read(a.entries().iter().position(|e| e.path == name).unwrap() as u32, u64::MAX).unwrap();
        let size = data.len() as u64 - (16 << 20);
        let disk: Arc<dyn Disk> = Arc::new(Bytes(data, 512));
        let with = |change: &dyn Fn(&mut Resized)| {
            let mut new = Resized::new(Known::of(disk.clone()).ok().unwrap(), size).ok().unwrap();
            change(Arc::get_mut(&mut new).unwrap());
            new.prove().is_ok()
        };
        assert!(with(&|_| {}));
        let mistakes: [(&str, &dyn Fn(&mut Resized)); 8] = [
            ("it begins to move somewhere else", &|x| x.moved.from += 1),
            ("the end goes one cluster too far", &|x| {
                let step = x.moved.from / Moved::STEP + 1;
                x.moved.before.iter_mut().skip(step as usize).for_each(|n| *n += 1)
            }),
            ("the map is that of the old volume", &|x| x.stretches.retain(|s| s.what != Anew::Map)),
            ("the entries are the old ones", &|x| x.stretches.retain(|s| s.what != Anew::Table)),
            ("their copy is the old one", &|x| x.stretches.retain(|s| s.what != Anew::Mirror)),
            ("the first sector is the old one", &|x| x.fixed.clear()),
            ("there is a cluster less", &|x| x.clusters -= 1),
            ("the map is shorter", &|x| x.map_size -= 8),
        ];
        for (what, change) in mistakes {
            assert!(!with(change), "{what}");
        }
    }

    /// Some mistakes in what is known of the clusters don't show in any entry, nor in the map. Only `is_right` goes through all of them.
    #[test]
    fn whoever_proves_it_compares_both_ways() {
        let a = frozen("windows.furl");
        let i = a.entries().iter().position(|e| e.path.starts_with("clusters of 512")).unwrap();
        let data = a.read(i as u32, u64::MAX).unwrap();
        let resized = |disk: Arc<dyn Disk>, size: u64| Resized::new(Known::of(disk).ok().unwrap(), size).ok().unwrap();
        // in the last half of this one there is nothing
        let mut new = resized(resized(Arc::new(Bytes(data, 512)), 200 * MB), 100 * MB);
        assert!(new.prove().is_ok());
        let taken = &mut Arc::get_mut(&mut new).unwrap().moved.taken;
        let nobody = taken.clusters * 3 / 4;
        assert!(taken.alike(nobody - 9000, taken.clusters) > 18_000 && !taken.has(nobody));
        taken.set(nobody, 1);
        assert!(new.prove().is_err(), "a cluster that is in use and belongs to nobody");
    }
}
